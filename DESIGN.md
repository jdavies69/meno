# elenchus — design, as built

A single-binary local learning engine: FSRS memory modelling per knowledge
component (KC), a prerequisite graph with fractional implicit repetition (FIRe),
and strict Socratic probing. Rust and SQLite own every decision. The model only
turns text into structured proposals, and Rust checks each one against the text
it claims to come from before using it.

Built against `fsrs 7.0.0` (pure Rust, FSRS-7, fractional-day elapsed time,
memory state `{stability, difficulty, stability_fast}`), `petgraph 0.8`,
`rusqlite 0.43` (bundled SQLite), `schemars 1.2`, `dom_smoothie 0.20`,
`ureq 3.6`.

Sections 1 to 4 are the specification. Section 5 is what was measured. Section 6
lists where the build departs from the first proposal and why. Section 7 is what
is not done.

## Running it

```
cargo build --release                      # target/release/elenchus
export ANTHROPIC_API_KEY=...               # or ELENCHUS_PROVIDER=openai, OPENAI_API_KEY,
                                           #    OPENAI_BASE_URL, ELENCHUS_MODEL
elenchus learn https://example.com/article # or a file, or "a topic in a sentence"
elenchus study                             # placement first, then what is due
elenchus status | calibrate | optimise | replay | courses
elenchus eval                              # guard suite, no model needed
elenchus eval --live --save run.json       # grader agreement with labels (calls the model)
cargo test --workspace                     # 66 tests, about a minute, no network
```

The default model is `claude-opus-5-5` over the Messages API, with server-side
refusal fallbacks switched on (`ELENCHUS_NO_FALLBACK=1` turns them off).
`ELENCHUS_MODEL` overrides the model. Any server that speaks OpenAI-style chat
completions with strict JSON Schema output also works.

## 1. Crate layout

```
crates/
  core/   elenchus-core — pure: no I/O, no clock, no model
    graph.rs        KC DAG, cycle rejection, transitive encompassing weights
    memory.rs       fsrs wrapper: review, retrievability, fractional credit
    evidence.rs     grader evidence -> episode outcome -> FSRS rating
    diagnostic.rs   placement: posterior over knowledge states, question choice, stop rule
    state.rs        events, the reducer, level rules, FIRe, remediation, replay
    schedule.rs     next action: place / remediate / review / introduce / idle
    metrics.rs      log loss, RMSE (bins), Cohen's kappa, paired bootstrap
    fit.rs          event log -> FSRS items -> compute_parameters, evaluate
    rng.rs          SplitMix64, so replay does not depend on a library's RNG
    sim/            synthetic learners, baselines, Monte Carlo harness
  cli/    elenchus — the binary
    store.rs        SQLite: content tables and the append-only event log
    llm/            provider trait, two providers, role schemas, strict-schema normaliser
    roles.rs        the prompts, and retry-with-faults around each call
    guards.rs       checks on every model output
    ingest.rs       URL / file / topic -> span-indexed chunks
    session.rs      the terminal loop, skill map, replay verification
    eval.rs         guard suite, live and recorded grader agreement
    eval/cases.json labelled answers, adversarial grader outputs, probe cases
```

`core` depends on `fsrs`, `petgraph` and `serde`. Everything that can be wrong
in a way a test can catch lives there.

## 2. SQLite schema

Content is written once. Learner history is one append-only log, and everything
else about the learner is derived from it by replay.
(Column types are abridged here; the exact statements are in `store.rs`.)

```sql
CREATE TABLE course (id INTEGER PRIMARY KEY, title TEXT, created_ms INTEGER,
  origin TEXT,                    -- url | file path | topic sentence
  provenance TEXT);               -- 'source' | 'model_generated' (topic-only)
CREATE TABLE chunk (course_id, idx, byte_start, byte_end, text,   -- verbatim source
  PRIMARY KEY (course_id, idx));
CREATE TABLE kc (course_id, idx,  -- dense index = engine id
  slug, statement, kind,          -- fact | procedure | mental_model
  rubric,                         -- JSON [{point, chunk, quote}], quote is source bytes
  misconceptions,                 -- JSON [{id, belief, tell}]
  PRIMARY KEY (course_id, idx));
CREATE TABLE anchor (course_id, kc, chunk, byte_start, byte_end); -- span within the chunk
CREATE TABLE edge (course_id, prereq, dependent, weight,
  PRIMARY KEY (course_id, prereq, dependent));
CREATE TABLE event (              -- the only source of truth about the learner
  seq INTEGER PRIMARY KEY AUTOINCREMENT, course_id, ts_ms, kind, kc, payload /* JSON */);
CREATE TRIGGER event_no_update BEFORE UPDATE ON event
  BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER event_no_delete BEFORE DELETE ON event
  BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TABLE review (seq INTEGER PRIMARY KEY,  -- derived cache; seq = closing event
  course_id, kc, ts_ms, record /* JSON ReviewRecord */);
CREATE TABLE transcript (seq INTEGER PRIMARY KEY,  -- seq = the probe event
  course_id, kc, question, answer,
  grade /* JSON: verified evidence, hits, what was struck, raw grader output */);
```

Events record observations, never conclusions:

| kind | payload | written when |
|---|---|---|
| `init` | engine config, FSRS parameters, engine version | course created |
| `probe_issued` | kc, probe kind, depth | a question is shown |
| `attempt_graded` | kc, verified evidence, latency, answer length, confidence | an answer is graded |
| `gave_up` | kc | the learner says they do not know |
| `told` | kc | the cited source span is shown |
| `diag_skipped` | — | the learner opts out of placement |
| `params_set` | FSRS parameters | after personal optimisation |

Ratings, memory states, predicted recall, levels, implicit credit, trust in that
credit, remediation and placement are all computed by the reducer. An event is
applied to the in-memory state first and appended only if the engine accepts it.
`elenchus replay` folds the log twice from `init` and compares the result with
the `review` rows cached while the sessions ran.

Each closed episode yields a `ReviewRecord`: kc, time, purpose, probe kind,
rating, recalled, predicted recall at the moment the first question was issued
(and the two hypotheses' predictions separately, see FIRe), elapsed days,
scaffold count, told, latency, confidence, misconception, level after. That
record is the unit of calibration and of FSRS fitting.

## 3. KC graph and state transitions

### Graph

Edge `p -> k` with weight `w` means *k is not introduced before p is in place*,
and *a successful unassisted repetition of k exercises p by a fraction w*. A
proposed graph with a cycle is rejected. Transitive credit is the maximum over
paths of the product of weights, dropped below 0.05. At most 128 KCs per course.

### Per-KC state

```
mem          FSRS-7 memory from explicit reviews only
mem_credit   the same memory if every implicit repetition counted in full
level        0..=5: unaware, heard of it, can follow, can do with help,
             can do independently, can teach
checks, unprompted          counted since the last lapse
edge_pass, explain_pass     level-5 gates
inferred, belief            placement's conclusion, until tested directly
told_at, misconceptions, lapses
```

### Episode (one visit to one KC)

```
probe (depth 0) ──PASS────────────────────────────► close
   │ VAGUE: partial or incomplete, nothing wrong said
   │ WRONG: incorrect, or a listed misconception
   ▼
narrower probe (depth 1, then 2) ──PASS───────────► close
   │ still no PASS            ┌── "I don't know" at any point (gave_up)
   ▼                          ▼
tell: show the cited source span and the rubric ► retest from another angle ► close
```

PASS needs `correct`, verified completeness of at least 0.7, no misconception
and no `needs_narrower_probe`. On first exposure there is no narrowing (new
material cannot always be derived): one attempt, then the source. A KC that
placement concluded the learner does not have skips even that: the source is
shown first and the first question is the retest. In placement an episode is a
single question with no feedback and no reveal.

### Evidence to rating

A fixed function in `evidence.rs`. No model and no self-assessment decides it.

| what happened | rating | recalled | unprompted |
|---|---|---|---|
| first attempt PASS, reasoning depth 3, thinking time under 15 s | Easy | yes | yes, unless told within the last 10 min |
| first attempt PASS | Good | yes | same |
| first attempt PASS, but thinking time over 2 min or confidence 1–2 | Hard | yes | no |
| first attempt VAGUE, later PASS, never WRONG, not told | Hard | yes | no |
| anything else: WRONG at any point, gave up, or told | Again | no | no |

Thinking time is latency minus a typing allowance per character. Self-reported
confidence can lower a rating and can never raise one.

### Levels

```
Again        level := clamp(level - 1, 1, 3); checks, unprompted, both gates reset; lapses += 1
Hard         level := max(level, min(3, level + 1))        never above 3 by Hard
Good/Easy    checks += 1; level := max(level, 3)
             if unprompted: unprompted += 1; edge_pass |= probe was edge case, devil's
               advocate or find-the-flaw; explain_pass |= explain-why at depth 3, complete
             level := 4 once checks >= 2 and unprompted >= 1
             level := 5 once level 4 and edge_pass and explain_pass
```

Invariant, checked after every event of simulated study with a noisy grader:
level 4 or above implies two passes and one unprompted pass since the last
lapse. Being told can never produce it, and neither can placement inference.

### FIRe

**Credit.** When an episode on `k` closes Good or Easy at time `t`, every
ancestor `a` that already has a memory state receives a fraction `c` (its
transitive weight) of a repetition:

```
full   = fsrs.review(a, Good, t)
s      := exp((1-c)·ln s      + c·ln full.s)
s_fast := exp((1-c)·ln s_fast + c·ln full.s_fast)
d      := d + c·(full.d - d)
last   := last + c·(t - last)
```

`c = 1` is exactly a full review and `c = 0` is no change; in between the result
is monotone and bounded by the two (tested). Hard and Again give no credit: help
was needed, so retrieval of the prerequisite cannot be attributed. Unlearned
ancestors get nothing.

**Trust.** The edge weights are a model's proposal about a text, not a
measurement of this learner. So the credit is not written into `mem`. It goes to
`mem_credit`, and each KC carries both hypotheses: `mem` (implicit repetition
does nothing) and `mem_credit` (it counts in full). Predicted recall is
`(1-κ)·R(mem) + κ·R(mem_credit)`, where κ is the posterior probability that
credit is real. κ starts at 0.5 and is updated at every explicit review where
the two predictions differ by more than 0.02, by the likelihood ratio of the
observed outcome (log-odds clamped to ±6). Explicit reviews update both
memories. If prerequisites keep being forgotten on the schedule the credit
implied, κ falls and the engine converges on plain FSRS.

**Failure.** Nothing is deducted from ancestors without direct evidence.
Instead the scheduler walks back: parents are ranked by suspicion
`max(w, 0.3) · (1 - held · R)` (held is 1, or placement's belief for a KC that
was only inferred), those above 0.08 are kept, and the top two are probed. A
suspect that fails becomes the new origin (depth limit 3) and its siblings are
dropped; if every suspect passes, the gap is local to `k`, which FSRS has
already made due again within minutes. Remediation probes are ordinary explicit
reviews. A first exposure that ends in a passed retest is learning, not a gap,
and starts no walk.

### Placement

Prior over knowledge states: KC `k` is known with probability
`π_k = (D_k + 1)/(D_k + 2)` when all its parents are known (`D_k` = number of
descendants) and 0.02 otherwise. On a chain that is the uniform prior over where
knowledge stops. Observation model: slip 0.10, guess 0.05.

The posterior is carried by sequential Monte Carlo: 4000 particles drawn exactly
from the prior, reweighted by each answer, resampled with Gibbs rejuvenation
when the effective sample size halves. The next question is the unsettled KC
with the highest mutual information between its answer and the knowledge state,
which on a chain is binary search. Placement stops when every marginal is at or
below 0.15 or at or above 0.85, or after 12 questions.

A KC answered correctly gets a real review. A KC inferred known (marginal at
least 0.85, never asked) gets a provisional state that comes due within a day,
level 2, and no prediction is scored for it until it has been tested. A KC with
marginal at most 0.15 is introduced from the source.

### Scheduling

`next_action(state, now)` is a pure function:

1. An episode in mid-flight continues: narrower probe, tell, or retest.
2. Placement, until its stop rule fires.
3. The remediation stack, if non-empty.
4. Due reviews (blended `R <= R*`, default 0.9), ranked by how much due material
   one repetition covers through the graph (`1 + Σ c` over due ancestors), then
   by closeness of `R` to `R*`. The KC just asked is skipped if another is due,
   and never repeats within 60 s. This is the interleaving.
5. A new KC, prerequisites first, whose parents each have a memory state and are
   at level 3 or inferred known; taken when no more than 3 reviews are due and
   the previous question was not also an introduction.
6. Otherwise idle until the next due time. The terminal waits if that is within
   ten minutes, so a just-missed KC comes back in the same sitting.

Probe kinds rotate per KC, the level-5 gates steer level-4 KCs toward
adversarial and explain-why probes, and `connect` is used only where there is a
prerequisite to connect to.

## 4. Model contracts

One trait: `complete(role, system, user, schema) -> JSON`. Every call is
stateless. Schemas are generated from the Rust types with `schemars` and
normalised for strict structured output: every object closed, every field
required, numeric bounds and formats removed (Rust enforces them when it
deserialises), nullable fields as `anyOf`.

**Extractor** — input: the source as numbered chunks. Chunking is deterministic,
each chunk is an exact byte slice of the cleaned source, and a source over
60,000 characters is refused, not truncated.

```json
{"title": "...",
 "kcs": [{"slug": "kebab-case", "statement": "...", "kind": "fact|procedure|mental_model",
          "anchors": [{"chunk": 3, "quote": "word for word from chunk 3"}],
          "rubric": [{"point": "...", "chunk": 3, "quote": "..."}],
          "misconceptions": [{"id": "...", "belief": "...", "tell": "..."}]}],
 "edges": [{"prereq": "slug", "dependent": "slug", "weight": 0.7}]}
```

Rust rejects the whole proposal, listing every fault, unless each quote is found
in the chunk it cites (matched on words and their order; case, spacing and
punctuation are ignored, and the stored span is the source's own bytes), each KC
has an anchor of at least four words and one to five rubric points, slugs are
unique, edges resolve, weights are in (0, 1], and the graph is acyclic. Up to
three attempts, each shown the previous attempt's faults.

Topic-only mode has no source, so a fourth call writes one. It is stored and
chunked like any other, marked `model_generated`, and the learner is told.

**Prober** — input: one KC, its source span, rubric and misconceptions (so it
knows what must not be given away), which misconceptions this learner has shown,
the probe kind, whether a narrower question or a post-reveal retest is wanted
and which rubric points the last answer lacked, the level, stability, predicted
recall and lapses, and earlier questions on the KC. Output: `{"question": "..."}`.

Rust rejects a question that is not exactly one question ending in its only
question mark, repeats seven consecutive words of the source (or most of a
rubric point, a rubric quote or the KC statement), contains a hint marker,
offers options, or overlaps an earlier question by 80% of its content words.
After three rejected drafts a fixed template built from the KC's name is used.
A draft that fails is never shown.

**Grader** — input: the question, the answer, the source span, the rubric, the
misconception list. The function that builds its prompt has no access to the
learner's history, level, confidence or schedule.

```json
{"rubric_hits": [{"point": 0, "learner_quote": "word for word from the answer"}],
 "contradiction": "the learner's words that contradict the source, or empty",
 "misconception_hit": "id or null",
 "correctness": "correct|partial|incorrect",
 "reasoning_depth": 0, "answer_completeness": 0.0, "needs_narrower_probe": false}
```

Rust keeps a rubric hit only if its quote is in the answer and is not something
the question itself supplied. Completeness is recounted from the surviving hits;
the grader's own figure is logged and ignored. A misconception id must be one of
the KC's. `correct` is cut to `partial` unless verified completeness reaches 0.7
with no verified contradiction and no misconception; reasoning depth is capped
at 1 when nothing was verified. An overclaim is retried once with the reasons,
and the retry is verified the same way. Verification can only remove credit.

There is no feedback writer. What the learner sees after answering is a fixed
line (pass, how many rubric points were shown in their words, or no) and, once
the episode has closed or a reveal is due, the source span itself.

## 5. What was measured

| claim | evidence | needs a model |
|---|---|---|
| state is a function of the log | replay bit-identical, through serialisation; binary's `replay` matches its cache | no |
| levels cannot be gifted | invariant after every event of 60 simulated streams, 10% grader noise | no |
| placement posterior is right | within 0.015 of exact enumeration (40k particles), 0.04 at the default | no |
| placement is fast | below | no |
| FIRe credit behaves | endpoints, monotone, bounded; credit only to learned ancestors, only on Good/Easy | no |
| the policy helps | paired Monte Carlo against two baselines | no |
| predictions can be scored and fitted | log loss, RMSE (bins), `compute_parameters` | no |
| guards hold | 26 grader, 14 prober, 16 extractor cases; scripted sessions | no |
| the wire formats are well-formed | binary run end to end against a local stand-in server | no |
| the grader agrees with labels | Cohen's kappa, `eval --live` | **yes — not yet run** |

Numbers, from `cargo test -p elenchus-core --test simulation -- --nocapture`:

- **Placement.** Chain of 15 KCs: 5.18 questions on average, 98.2% of KCs
  classified correctly; a fixed quiz of the same length, 92.7%. Random 40-KC
  courses: the 12-question budget is always used, 86.0% against 81.0% for a
  fixed quiz and 77.0% for the best constant guess.
- **Policy.** 200 simulated learners, 40 KCs, 15 units a day for 14 days,
  retention measured 14 days after the last session. Fraction retained: engine
  0.553, the same FSRS scheduler with no graph and no placement ("flashcards")
  0.526, blocked practice 0.445. Per 100 units of study the engine retains
  +0.022 more than flashcards (95% CI +0.016 to +0.028, better for 70% of
  learners) and +0.065 more than blocked (CI +0.058 to +0.072, 94%).
- **Implicit credit.** Against the same engine with credit off: +0.018 retained
  when the learner really does get implicit practice (CI +0.010 to +0.025), and
  −0.036 when they get none at all (CI −0.042 to −0.029). In that worst case the
  engine is still +0.023 ahead of flashcards. Trust ends at 0.66 when credit is
  real and 0.52 when it is absent: two weeks is not long enough for it to learn
  much.
- **Calibration.** FSRS-7 defaults on a learner whose forgetting curve is a
  different shape: 6510 predictions, mean predicted 0.758 against 0.856
  observed, log loss 0.4172, RMSE (bins) 0.1155. Always predicting the observed
  rate scores 0.4118, so unfitted defaults are no better than a constant here.
  Fitting on 5363 reviews takes held-out log loss from 0.4234 to 0.3624 and
  RMSE (bins) from 0.1427 to 0.0702.
- **Guards**, from `elenchus eval`: scripted graders claim a pass on 8 answers
  that do not deserve one. After verification, none of those backed by invented
  or question-supplied quotes passes. Two do pass, and are declared in the case
  file as the limit of the method: a grader that misjudges while quoting the
  learner's real words is not caught by quote checking.

What these do and do not show. The simulated learner forgets exponentially while
the scheduler assumes FSRS-7, so the two are not the same model, but the
simulation still shares my assumptions about how prerequisites and implicit
practice work. It shows the logic is right and the policy is better under those
assumptions. The margin over plain FSRS flashcards is real but small, and it
comes mostly from introducing unknown material from the source instead of
quizzing it cold; placement by itself is close to neutral. Only `calibrate` on a
real log, and delayed tests on a real person, show it works on that person.

The guard suite shows what verification removes. It does not show that the
grader is good. That is what `eval --live` measures: Cohen's kappa between the
grader's verified verdicts (pass / vague / wrong) and the labels on 26 answers
across correct, vague, partial, confident-wrong, bluffing and prompt-injection
cases, with a floor of 0.6 and zero tolerated false passes. It makes about 42
model calls and has not been run. The labels were written with the cases, by the
same author; `--cases FILE` takes your own.

## 6. Where the build departs from the first proposal

- **Placement sampler.** Gibbs chains were proposed and were measurably wrong
  (0.834 against an exact 0.890 on one case): single-site moves mix too slowly
  between "guessed the hard one" and "knows everything beneath it". Replaced by
  sequential Monte Carlo.
- **FIRe is hedged.** Writing credit straight into the memory state cost 0.08
  retention when the learner got no implicit practice, and fell below plain
  flashcards. The two-hypothesis form halves that loss and stays above
  flashcards.
- **Tell first when placement says unknown,** and no narrowing on first
  exposure. Asking a cold question placement had already answered made
  placement a net cost.
- **`gave_up` event.** "I don't know" goes straight to the source instead of
  through two narrower probes.
- **The prober sees the rubric and source.** The proposal withheld them to
  prevent leaks. It cannot avoid giving away what it has not seen, and it cannot
  aim at a missing rubric point. Leak prevention is the output check instead.
- **The prober returns only the question.** Rust chooses the probe kind.
- **Readiness** is "parents have a memory state and are level 3 or inferred",
  not "parents at level 3": otherwise inferred-known prerequisites block
  everything above them.

## 7. Not done

- The live grader run above. Nothing in this repository has called a real model.
- The probe leak check is lexical. A question that gives the answer away in
  different words passes it.
- Trust in implicit credit is one number per learner, not per edge.
- No forward penalty to dependents when a prerequisite lapses, and no final
  mixed assessment.
- Sources over 60,000 characters and courses over 128 KCs are refused.
- One learner per database. No TUI, no web interface.
