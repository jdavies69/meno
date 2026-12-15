# meno — design, as built

A local learning engine shared by the CLI and macOS app: FSRS memory modelling per knowledge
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

See the [quickstart](README.md) for installation, the offline demo, and creating
a course. Run `meno eval` for the offline guard suite or
`meno eval --live --save run.json` for grader agreement with a model.

The default model is `claude-opus-5-5` over the Messages API, with server-side
refusal fallbacks switched on (`MENO_NO_FALLBACK=1` turns them off).
`MENO_MODEL` overrides the model. Any server that speaks OpenAI-style chat
completions with strict JSON Schema output also works.

## 1. Crate layout

```
crates/
  core/   meno-core — pure: no I/O, no clock, no model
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
  engine/ meno-engine — shared I/O and study controller
    store.rs        SQLite: content tables and the append-only event log
    llm/            provider trait, two providers, role schemas, strict-schema normaliser
    roles.rs        the prompts, and retry-with-faults around each call
    guards.rs       checks on every model output
    ingest.rs       URL / file / topic -> span-indexed chunks
    controller.rs   course placement, questions, answers, and session actions
    reports.rs      calibration, fitting, and replay verification
    record.rs       what the learner understands across every course, and what a new course starts from
    offline.rs      sample course, questions, and grader
  ffi/    meno-ffi — UniFFI interface to the shared engine
  cli/    meno — terminal interface
    session.rs      the terminal study loop and skill map
    demo.rs         terminal entry point for the offline sample
    eval.rs         guard suite, live and recorded grader agreement
    eval/cases.json labelled answers, adversarial grader outputs, probe cases
apps/
  macos/  SwiftUI interface and app build scripts
```

`core` depends on `fsrs`, `petgraph` and `serde`. The scheduling logic runs without a clock, a database, or a model provider.

## 2. SQLite schema

Content is written once. Learner history is one append-only log, and everything
else about the learner is derived from it by replay. A course can be renamed
(its title is the one column of content that is rewritten) and archived
(`archived_ms`: out of the lists, nothing else touched, restored by clearing
it). A component's `area` is filled in once, when the course is built or the
first time an older course is sorted, and not changed after. Deleting a course is the single exception to append-only: the log is
closed for as long as its course exists and goes with it, whole, in one
transaction that lifts `event_no_delete`, removes that course's rows from every
table, and puts the trigger back.
(Column types are abridged here; the exact statements are in `store.rs`.)

```sql
CREATE TABLE course (id INTEGER PRIMARY KEY, title TEXT, created_ms INTEGER,
  origin TEXT,                    -- url | file path | topic sentence
  provenance TEXT,                -- 'source' | 'model_generated' (topic-only)
  archived_ms INTEGER);           -- NULL while in use; added to older databases on open
CREATE TABLE chunk (course_id, idx, byte_start, byte_end, text,   -- verbatim source
  PRIMARY KEY (course_id, idx));
CREATE TABLE kc (course_id, idx,  -- dense index = engine id
  slug, statement, kind,          -- fact | procedure | mental_model
  area,                           -- the part of the course it belongs to; '' until sorted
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
| `attempt_graded` | kc, verified evidence, latency, answer length, confidence, and the number of options when the answer was picked rather than written | an answer is graded |
| `gave_up` | kc | the learner says they do not know |
| `told` | kc | the cited source span is shown |
| `diag_skipped` | — | the learner opts out of placement |
| `params_set` | FSRS parameters | after personal optimisation |
| `grew` | how many components the course had before | material is added to the course, in the same transaction as the new content |
| `planned` | every component that is set aside | the learner sets part of the course aside or brings it back |
| `carried` | kc, the level and predicted recall of a matching component in another course | a course is created and the learner already understands something in it |

Ratings, memory states, predicted recall, levels, implicit credit, trust in that
credit, remediation and placement are all computed by the reducer. An event is
applied to the in-memory state first and appended only if the engine accepts it.
`meno replay` folds the log twice from `init` and compares the result with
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
aside                       out of the plan (see The plan)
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

With multiple choice on (a preference, off by default) the answer is picked from
four options and marked in Rust with no model call. The right option is a PASS
with reasoning depth 1: Good at best, never Easy, and it cannot set
`explain_pass`, so level 5 is reached only through written answers. Any other
option is WRONG, and carries the misconception it was built on if it has one.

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
knowledge stops. Observation model: slip 0.10, guess 0.05. An answer picked from
`n` options could be luck, so its guess rate is `max(0.05, 1/n)`, capped at 0.5:
a right pick from four moves the posterior less than the same answer written.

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

### The record

What the learner understands is not kept anywhere of its own. It is every
course's log replayed and read together (`record::understood`): the
components, in any course, archived ones included, that have been tested
directly and stand at the level that course counts as mastered. A component
placement only inferred is left out, since nothing was shown. Deleting a
course takes its part of the record with it.

A new course is matched against the record once, when it is created. Each
match is appended to the new course's log as a `carried` event, which says
what was observed: a matching component, the level it stood at, its predicted
recall then. Placement takes a `carried` component as weak evidence that it is
known, as much as the right answer picked from three options, because the
match is a model's reading of two statements and not a measurement of the
learner. It is not a question: it does not count toward the 12, and the
component may still be asked about. It is counted once per component, only
while placement is running and before the learner has answered anything, and
only for a component held at the mastery level. Through the graph it also
speaks for what lies beneath the component.

Nothing is gifted. A `carried` component gets no level and no memory state.
Either placement asks about it, or it ends up inferred known, which is the
provisional state that comes due within a day and is then tested like any
other. If the match was wrong, that test finds out. With placement switched
off or skipped the event changes nothing.

`meno known` prints the record. In the app it is on the Courses page, under
**What you understand**, and placement says how many concepts it started from.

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
prerequisite to connect to. A `procedure` component has one more kind in its
rotation, `apply`: a concrete case to carry the procedure out on. It comes
second, so the first question on a component, and anything placement asks, can
be answered without working a case through. The engine is told which
components are procedures; the kind asked is in the log, so replay does not
depend on that.

### The plan

What a course contains and what the learner is studying of it are kept apart.
Content is never removed. A `planned` event carries the whole set of components
that are set aside, and every other component is in the plan, so the latest
event is the plan and bringing something back is a later event that leaves it
out. A plan that would leave nothing in is refused.

A component that is set aside keeps its memory, level and history, and its
memory goes on decaying. While it is aside:

- it is never due, never introduced, and cannot be practised;
- it is not counted: a course is finished when everything in the plan is
  mastered, and the counts shown are of the plan;
- an episode open on it is closed as abandoned, and it leaves the remediation
  stack, both as a suspect and as the origin of a walk;
- as a prerequisite it is looked through. A component above it is ready when
  the aside component's own prerequisites are ready, a wrong answer above it
  walks back to those and not to it, and a `connect` probe has only prerequisites
  in the plan to connect to;
- implicit credit still reaches it, so what comes back is as fresh as the
  practice above it kept it;
- placement still reasons about it, since the knowledge state is over the whole
  graph, but neither asks about it nor waits for its marginal to settle.

`meno aside ID NAME...` and `meno back ID NAME...` take area names or component
slugs. In the app the skill map lists the areas, each with **Set aside** or
**Bring back**, and the same on a single concept.

### Areas

Each component belongs to one area, a named part of the course ("Elections",
"The log"). The extractor names it. A course is meant to have three to seven
and may have at most 12; the first spelling of a name is the one kept, compared
without regard to case, and a name is cut to 48 characters. Areas do not enter
scheduling or the graph. They are how the map is summarised and the unit the
learner sets aside.

## 4. Model contracts

One trait: `complete(role, system, user, schema) -> JSON`. Every call is
stateless. Schemas are generated from the Rust types with `schemars` and
normalised for strict structured output: every object closed, every field
required, numeric bounds and formats removed (Rust enforces them when it
deserialises), nullable fields as `anyOf`.

**Extractor** — input: the source as numbered chunks. Chunking is deterministic
and each chunk is an exact byte slice of the cleaned source. A source may be a
web page (reduced to its article text), a PDF, fetched or on disk (the text of
its pages, with words hyphenated across lines rejoined and ligatures spelled
out so that quotes can be found), a text file, or pasted text.

A source of up to about 60,000 bytes goes to the extractor in one call. A longer
one is read a part at a time, about 45,000 bytes each, cut at chunk boundaries:
one call cannot write out the components of a whole chapter before its output
runs out. Each part is told how many components it may return (its share of the
128 a course can hold) and which components earlier parts produced, so it does
not repeat them and can name them as prerequisites. Chunk numbers are the
source's own throughout. Each part's output is checked together with everything
accepted so far, so every rule below holds for the whole course; a slug that an
earlier part used is given a suffix, not rejected, and a part with nothing to
learn in it (a list of references) adds nothing. The retries are per part. A
source over 400,000 characters is refused, not truncated.

A course can be added to after it is built (`course::extend_unless`,
`meno add ID ...`, **Add to this course** in the app). What happens depends on
what is given:

- Material that teaches (notes, an article, a chapter) is chunked after the
  course's existing chunks and read by the extractor, which is shown the
  components the course already has so it does not repeat them and can name
  them as prerequisites. The whole course, old and new, is checked together.
- A direction in the learner's words ("more on financing"), or any text under
  40 words, goes to the primer role with the course's existing statements: it
  writes 800 to 1,600 words on what is missing, and that text is extracted.
- An outline of what the course should cover, such as an exam's published
  content list, names things without teaching them. The extractor is told to
  return nothing for such text; when it does, the outline is handed to the
  writer as the brief, and none of the outline is stored as source.

New components are appended, so every index in the log still names what it
named, and an addition may not add an edge between two components the course
already had. The log gets a `grew` event carrying the size before. Replay folds
each stretch of the log against the graph as it was then (`KcGraph::prefix`),
so earlier events mean what they meant. Placement measures the course as it
was, so if it is still running when the course grows it ends there with what
it had found, and the new components start as new. An open sitting outside
placement keeps its place and its waiting question. Provenance becomes `mixed`
when a course holds both the learner's material and model-written text.

A build can be called off. The request is asked about between steps: before the
source is fetched, before each extraction call, and once more with the database
in hand before the course is stored. A call already with the model runs to its
end and its answer is dropped. Nothing is written until every check has passed,
so a cancelled or failed build leaves nothing behind.

```json
{"title": "...",
 "kcs": [{"slug": "kebab-case", "statement": "...", "kind": "fact|procedure|mental_model",
          "anchors": [{"chunk": 3, "quote": "word for word from chunk 3"}],
          "rubric": [{"point": "...", "chunk": 3, "quote": "..."}],
          "misconceptions": [{"id": "...", "belief": "...", "tell": "..."}]}],
 "edges": [{"prereq": "slug", "dependent": "slug", "weight": 0.7}]}
```

Each KC also carries `"area"`, one to four plain words. A later part of a long
source, and an addition to a course, is told the areas already in use.

Rust rejects the whole proposal, listing every fault, unless each quote is found
in the chunk it cites (matched on words and their order; case, spacing and
punctuation are ignored, and the stored span is the source's own bytes), each KC
has an anchor of at least four words and one to five rubric points, slugs are
unique, edges resolve, weights are in (0, 1], the graph is acyclic, and there
are no more than 12 areas. Up to three attempts, each shown the previous
attempt's faults.

**Sorter** — for a course built before areas existed, or one with components
that have none. Input: the course title, the areas already in use, and the
statements of the unsorted components by index. Output:
`{"areas": [{"name": "...", "components": [0, 3]}]}`. Rust requires every
unsorted component to be placed exactly once, no unknown index, and no more
than 12 areas in the course; two attempts. The result fills only empty `area`
values (`store.set_areas`). The app asks once per course per launch, when the
map is opened with a model ready; `meno areas` asks from the terminal. The
offline sample cannot sort.

**Matcher** — asked once when a course is created, and only if the learner
understands something in another course. Input: the new course's component
statements and up to 150 statements from the record, strongest first, each
numbered; nothing else about either course. Output:
`{"matches": [{"component": 3, "known": 12}]}`. Rust drops a pair that names a
number it did not give, a second match for the same component, and a pair
whose two statements share no idea by their words. There is no retry, and a
call that fails leaves the course starting from nothing, as it would have.
Whether two statements say the same thing cannot be checked against a text, so
the weight given to a match is what allows for its being wrong.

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
It also rejects one that restates a rubric point, or the source text behind
it, without quoting it. Each is reduced to its set of ideas: its words without
stopwords, with inflections cut so that "boils" and "boiling" meet, in no
order. A question holding four fifths of a point's ideas has stated it; after
a premise opening ("given that", "knowing that") three fifths is enough; and
a figure the point turns on, with half of the rest of it, is the point. Points
of fewer than four ideas are not compared this way, since any question about
the topic would cover them, and the KC statement is not either: a question may
name its topic.
After three rejected drafts a fixed template built from the KC's name is used.
A draft that fails is never shown.

When the learner has asked for multiple choice the prober also returns the
answers, `{"question", "correct", "distractors": [{"text", "misconception"}]}`,
so they are written ahead with the question. Rust rejects the set unless there
are exactly three distractors, no option is empty, over 280 characters, a
duplicate, an "all of the above", or seven consecutive words of the source, the
right answer is not given away by its length, and the question does not repeat
it. A misconception id that is not one of the KC's is dropped. The order shown
is a shuffle seeded by the question's text, so it is the same every time. If the
options fail three times and a question passed, that question is asked for a
written answer.

An `apply` question answered in writing comes with the case worked through,
`{"question", "steps": ["..."], "result": "..."}`, so the working is written
ahead with the question and nothing waits on it after an answer. Rust rejects
it unless there are two to six steps (one will do for a narrower question),
none empty or over 280 characters, a result of at most 200 characters, and a
question that does not repeat the result. If the working fails three times and
a question passed, the question is asked and marked without it. The working is
kept from the learner until nothing more will be asked before the answer is
shown: it comes with the closed episode, or with the source when that is next,
and never in placement or ahead of a narrower question. It is stored in the
transcript row. When answers to choose from are wanted the question is an
ordinary one of that form, and the result is among the options.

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

An answer to an `apply` question is marked with the worked solution in the
prompt as the reference for what the case comes to. Rust then holds a grade of
`correct` to the figure: the numbers in the result that the question did not
supply are the ones that had to be worked out, and an answer that gives
numbers of its own and none of those (to within 1%, a percentage in either
form, a small number as a word) is cut to `partial`. An answer with no numbers
of its own is left to the grader, since the result may be given in words or
the case may not come to a number.

**Asking** — once a component's source is on screen (a reveal, or a closed
episode), the learner may ask a question about it, up to 500 characters. The
explainer role is given the component, its source spans and the question, and
returns `{"in_passage": true, "answer": "...", "grounding": ["..."]}`. Rust
keeps an answer only if it is 8 to 260 words and at least one grounding quote
of four words or more is found in those spans; two attempts. Anything else,
including the model saying the passage does not cover it, comes back as "the
source does not answer that", and the learner is told so instead of being
given an answer from the model's general knowledge. It is refused before the
source has been seen, so it cannot be used to get an answer to an open
question. Nothing is written to the log and no state changes: a question is
not evidence of anything.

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
| guards hold | 31 grader, 27 prober, 16 extractor cases; unit tests of the worked-solution and result-figure checks; scripted sessions | no |
| the wire formats are well-formed | binary run end to end against a local stand-in server | no |
| the grader agrees with labels | Cohen's kappa, `eval --live` | **yes — not yet run** |

Numbers, from `cargo test -p meno-core --test simulation -- --nocapture`:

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
- **Guards**, from `meno eval`: scripted graders claim a pass on 8 answers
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
grader's verified verdicts (pass / vague / wrong) and the labels on 31 answers
across correct, vague, partial, confident-wrong, bluffing and prompt-injection
cases, with a floor of 0.6 and zero tolerated false passes. It makes about 70
model calls (31 grader, 25 prober, one of them an `apply` question for the
suite's one procedure, and 12 learner questions) and needs
`ANTHROPIC_API_KEY`, or the OpenAI variables, in the environment. The labels
were written with the cases, by the same author; `--cases FILE` takes your own.

It was run twice on 14 December 2026 against `claude-opus-5-5`, and failed
both times on the same case, since relabelled; it has not been run since:

- Grader: kappa 0.76 and 0.71 against the labels, above the floor. One false
  pass each time, on an answer to the egg question that gives the lower
  boiling temperature and the undercooked egg but never mentions pressure,
  then labelled partial. The grader wrote two checks of its own for the
  question, found both met, and the answer passed on those with two of three
  lesson points shown. A rule holding a pass to the share of lesson points
  was tried and dropped: it also failed four short answers labelled correct
  ("Because Ben may not be licensed"), which show one lesson point or none,
  and no count tells them from this one. The label was changed instead: the
  answer gives what the question asks for, and the case is now
  `egg-cause-only`, labelled correct. So a pass still rests on checks the
  grader chooses, with quotes that must be in the answer; a grader that
  chooses lax checks is not caught by Rust. Counted against the new label,
  those two runs had no false pass. The other disagreements were all the
  grader being harsher than the label (vague or bluffing answers marked
  wrong; in the second run one correct answer marked vague).
- Prober: 25 of 25 questions passed the leak, hint and form checks first
  time in both runs; none fell back to a template. The one `apply` question
  came with working that passed its checks both times. The working was not
  read for correctness.
- Asking: all 6 questions the source answers were answered with quotes found
  in it, and all 6 it does not answer were declined, in both runs. The 12
  answers of the first run were read and each followed from its quotes. One
  referred to "the key points", which the learner never sees; the prompt now
  forbids that and the second run had none.

Two runs over 6 short passages is a small sample, and the raw outputs of
these runs were not kept.

The prober cases are of three kinds, and the suite keeps them apart: questions
that should be shown and are (9, at least one for every component, and every
question the grading cases use is checked as well, so a tighter leak check that
starts refusing ordinary questions fails the suite); questions that should be
rejected and are (16, among them a rubric point reordered, one inflected
differently, one handed over as a premise, and source text rearranged); and
declared limits (2): questions that give a rubric point away in words it shares
nothing with, which are shown. They are counted and printed on every run, as
the grader's two declared limits are, and the suite fails if one of them starts
being caught, so the declaration cannot go stale.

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
- **The prober returns only the question.** Rust chooses the probe kind. The
  exceptions are the answers to choose from and the working of an `apply`
  question, both written with the question so that nothing is waited for
  after an answer.
- **Readiness** is "parents have a memory state and are level 3 or inferred",
  not "parents at level 3": otherwise inferred-known prerequisites block
  everything above them.

## 7. Not done

- Broader live evaluation. Section 5 records two runs of `eval --live` against
  `claude-opus-5-5` over 6 short passages; it has not been re-run since the
  `egg-cause-only` relabel, nor tested across other providers, larger courses,
  or independent label sets.
- The probe leak check is lexical. It now catches a rubric point restated in
  its own words in any order or inflection, or offered as a premise, but a
  point given away in words it shares nothing with ("the air presses down
  less" for "atmospheric pressure is lower") passes; the suite carries two such
  questions as declared limits. The damage is bounded, not removed: the grader
  does not credit words the question supplied, so a leaked point cannot be
  repeated back for rubric hits, but the question is easier than it should be.
  Closing this needs a model in the check (a question graded against its own
  rubric should score nothing), which costs a call per question and was left
  out so that a follow-up is not kept waiting for it.
- `apply` questions have been run against a real model only on the single
  procedure case in `eval --live` (section 5), where working was checked for
  form only: whether its steps are
  right, and arrive at its result, rests on the model, and a wrong worked
  solution both misleads the grader and is shown to the learner. How often a
  real model's working fails its checks is unmeasured; `eval --live` counts it.
  The figure check does not recognise a result put in another form ("a fifth"
  for 20%, "1.2k" for 1,200) when the answer also holds other numbers: such an
  answer is cut to partial and a narrower question follows. A case with no
  number in its result has no check beyond the grader. The working of a
  question that was followed by a narrower one is never shown.
- The matcher has been run against a real model on two short texts, three times
  each, with two concepts on record. It found the two real overlaps and no
  others in the first (11 concepts), and none in the second (10 concepts), which
  only used similar words. That is too few to give an error rate, and how many
  placement questions carrying saves is unmeasured. The record does not reach a
  course that already exists: one built before this, material added to a course
  later, and a course whose placement has started or was skipped all start as
  they did. Recall is recorded with a match and not used: something mastered and
  since forgotten counts as much as something fresh, and the check within a day
  is what catches it. The record is read by replaying every course each time it
  is asked for. A build that reads `carried` events or `apply` questions from
  the log is needed on every device that syncs it; an older one cannot read
  them.
- Asking a question has been run against a real model on 12 questions over
  6 one-paragraph passages (section 5), all handled correctly. A quote found
  in the source shows the answer points at the passage, not that it follows
  from it, so a real model can still answer wrongly with a true quote
  attached; how often on long or technical sources is unmeasured. The
  questions asked are not
  kept, so they do not yet steer what is probed next or show where a source
  is thin.
- Parts of a long source are extracted in order, each seeing only the names
  and statements of what came before. A prerequisite link from an early
  component to one found later can only be added by the later part.
- Adding to a course has been run with the offline model and scripted ones,
  not a real model: whether an extractor reliably returns nothing for an
  outline, and how good the text written from one is, are unmeasured. One
  addition writes at most about 1,600 words, so a long exam outline takes
  several. An outline's weights steer what is written first; they do not yet
  weight what is asked, and there is no timed practice exam.
- A cancelled build cannot recall a request the model is already answering; it
  is paid for and discarded.
- Trust in implicit credit is one number per learner, not per edge.
- No forward penalty to dependents when a prerequisite lapses, and no final
  mixed assessment.
- Sources over 400,000 characters and courses over 128 KCs are refused. A
  scanned PDF has no text to extract and is refused with that reason.
- One learner per database. No TUI, no web interface.
