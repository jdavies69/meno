//! A stand-in model that needs no network and no key, and a sample course to
//! use it on. It exists so every screen and every path can be exercised
//! offline. The sample uses a fixed bank and word matching. Imported notes
//! use a bounded source grammar with evidence tied to the displayed question.

use crate::Res;
use crate::controller::{Controller, Cx, Step};
use crate::guards;
use crate::ingest;
use crate::llm::schema::{ExEdge, ExKc, ExMisconception, ExRubric, ExtractOut, KcKind, Quote};
use crate::llm::{Llm, LlmError, Request, Role};
use crate::roles;
use crate::store::{Course, CourseContent, Store};
use meno_core::Ts;
use meno_core::state::Mode;
use serde_json::{Value, json};

pub const DESCRIPTION: &str = "offline sample (no model: fixed questions, word-matching grades)";

pub(crate) mod source;
pub mod cards;

/// The display name is derived, never stored as a replacement key.
pub fn note_title(kc: &crate::store::KcContent) -> Option<String> {
    if kc.kind == cards::KIND { return Some("Student question".into()); }
    if !source::imported(kc) { return None; }
    Some(source::parse(&kc.statement).map_or_else(|| "Source note".into(), |fact| fact.title))
}

pub(crate) fn sample_component(kc: &crate::store::KcContent) -> bool {
    SAMPLE_KCS.iter().any(|k| k.statement == kc.statement && k.slug == kc.slug)
}

// ---------------------------------------------------------- sample course

const SAMPLE_TITLE: &str = "Raft consensus";
const SAMPLE_ORIGIN: &str = "Built-in sample";

const SAMPLE_SOURCE: &str = "\
Raft keeps a replicated log consistent across a cluster of servers by electing one leader at a time. \
A candidate becomes leader only when it collects votes from a majority of the servers, and each server grants at most one vote in a given term. \
Because any two majorities of the same cluster share at least one server, two candidates cannot both win the same term.

Time in Raft is divided into terms, which are numbered with consecutive integers and act as a logical clock. \
Every message carries the sender's term. A server that sees a larger term than its own adopts it, \
and a leader or candidate that sees a larger term steps down to follower at once. This is how stale leaders are detected.

If two candidates start at the same moment, the vote can split and nobody wins. \
Raft makes this rare by having each server choose its election timeout at random from a fixed range. \
The server whose timer expires first usually asks for votes and wins before the others time out, and its heartbeats then reset their timers.

Logs obey the log matching property. If two entries in different logs have the same index and the same term, they hold the same command, \
and the logs are identical in every entry before that one. The leader maintains this by sending the index and term of the preceding entry \
with each append request, and a follower refuses the request when its own log does not match there.

A new leader must already hold every committed entry. To guarantee it, a voter refuses its vote to a candidate whose log is less up to date than its own. \
The log whose last entry has the later term is more up to date, and when the last terms are equal the longer log is.

A leader counts replicas only for entries from its own term. An entry from an earlier term is never committed by counting replicas, \
because a later leader could still overwrite it. Once an entry from the current term is committed, every entry before it is committed as well.";

struct SampleKc {
    slug: &'static str,
    statement: &'static str,
    kind: KcKind,
    anchor: &'static str,
    /// (what a complete answer contains, the source words that make it true)
    rubric: [(&'static str, &'static str); 2],
    /// (id, belief, tell)
    misconception: Option<(&'static str, &'static str, &'static str)>,
    open: [&'static str; 3],
    narrow: [&'static str; 2],
    retest: [&'static str; 2],
    /// Answers to choose from, the same whichever question is asked: the
    /// right one, then three wrong ones. Where the component lists a
    /// misconception, the first wrong one is what it leads to.
    options: [&'static str; 4],
    /// For a procedure, a case to carry it out on: the question, the steps
    /// of the working, and what they arrive at.
    apply: Option<(&'static str, &'static [&'static str], &'static str)>,
}

const SAMPLE_KCS: [SampleKc; 6] = [
    SampleKc {
        slug: "quorum-intersection",
        statement: "Any two majorities of one cluster overlap in at least one server, so two leaders cannot be elected in the same term.",
        kind: KcKind::MentalModel,
        anchor: "any two majorities of the same cluster share at least one server",
        rubric: [
            ("Two majorities of the same cluster always have a server in common.", "any two majorities of the same cluster share at least one server"),
            ("A server gives only one vote per term, so that shared server cannot back both candidates.", "each server grants at most one vote in a given term"),
        ],
        misconception: Some((
            "two-leaders-one-term",
            "A partitioned cluster can elect two leaders in one term, one on each side.",
            "says both sides of a partition can each elect their own leader in a single term",
        )),
        open: [
            "A five-server cluster is cut into a group of three and a group of two. Can both groups elect a leader for term 7, and what stops it or allows it?",
            "Someone proposes letting a candidate win with exactly half of the votes in a six-server cluster. What could go wrong within a single term?",
            "A teammate claims that with seven servers, two different candidates could each gather four votes in term 12. What is wrong with that claim?",
        ],
        narrow: [
            "Picture the group of servers that voted for one winner and the group that voted for another during one term. What must be true of those two groups?",
            "If one server ended up in both winning vote counts for a term, which rule about its ballot would it have broken?",
        ],
        retest: [
            "A nine-server cluster loses contact between a group of five and a group of four. Which group can still choose a leader, and why can the other not?",
            "Why does Raft ask for more than half of the whole cluster instead of more than half of the servers a candidate can currently reach?",
        ],
        options: [
            "Only one candidate can win a term: two majorities always overlap in a server, and a server votes once per term.",
            "Each side of a split cluster can elect its own leader in the same term.",
            "Two candidates can both win a term, and the one with the lower server id then gives way.",
            "A candidate needs votes only from most of the servers it can still reach.",
        ],
        apply: None,
    },
    SampleKc {
        slug: "term-numbers",
        statement: "Terms are a logical clock: a server that sees a larger term adopts it, and a leader or candidate steps down.",
        kind: KcKind::MentalModel,
        anchor: "terms, which are numbered with consecutive integers and act as a logical clock",
        rubric: [
            ("Terms increase and are carried on every message.", "Every message carries the sender's term"),
            ("Seeing a larger term makes a leader or candidate step down.", "a leader or candidate that sees a larger term steps down to follower at once"),
        ],
        misconception: None,
        open: [
            "A leader is cut off for a minute while the rest of the cluster elects a replacement. When the old leader's next message reaches a follower, what happens to that old leader and why?",
            "A follower holding term 4 receives a request stamped with term 6. What does the follower do about its own term before anything else?",
            "Why is a plain counter enough for Raft to tell a stale leader from a current one, without synchronised wall clocks?",
        ],
        narrow: [
            "When a candidate hears from a server whose term number is bigger than its own, what role does the candidate take next?",
            "What piece of information travels on each Raft message that lets the receiver judge whether the sender is out of date?",
        ],
        retest: [
            "Two servers disagree about who leads: one believes in a leader from term 3, the other follows a leader from term 5. How does the first server find out it is behind?",
            "What would break if a leader ignored messages stamped with a term higher than its own?",
        ],
        options: [
            "Every message carries a term: the server holding the smaller one adopts the larger, and a leader or candidate there steps down.",
            "The server holding the larger term lowers it to match, so the old leader carries on.",
            "Terms are compared only during elections, so a stale leader is noticed at the next vote.",
            "Servers compare wall-clock timestamps, and the most recent message wins.",
        ],
        apply: None,
    },
    SampleKc {
        slug: "split-vote-prevention",
        statement: "Randomised election timeouts make split votes rare, because one server usually times out first and wins.",
        kind: KcKind::Procedure,
        anchor: "having each server choose its election timeout at random from a fixed range",
        rubric: [
            ("Each server picks its election timeout at random from a range.", "having each server choose its election timeout at random from a fixed range"),
            ("The first server to time out wins, and its heartbeats stop the others.", "The server whose timer expires first usually asks for votes and wins before the others time out"),
        ],
        misconception: Some((
            "tie-broken-by-id",
            "A split vote is settled by server id or a fixed priority.",
            "says the lowest or highest id, or a fixed priority, decides the tied election",
        )),
        open: [
            "Every server in a cluster is misconfigured with an identical 200 ms election timeout, and the leader crashes. What pattern would you expect in the elections that follow?",
            "Two candidates tie in an election and nobody wins. What keeps the same tie from repeating over and over?",
            "A colleague says Raft settles a tied election by letting the candidate with the lowest id win. How would you respond?",
        ],
        narrow: [
            "After a tie, what is different about each server's timer the next time round?",
            "Once one server's timer runs out ahead of the rest, what does it do that keeps the others from starting their own election?",
        ],
        retest: [
            "Suppose the timeout range were shrunk to a single millisecond wide. What would happen to how often elections fail to pick a winner?",
            "Why does a newly elected leader send heartbeats straight away instead of waiting for client requests?",
        ],
        options: [
            "Each server draws a random election timeout from a range, so one usually times out first, wins, and its heartbeats hold the others back.",
            "A tied election is settled by server id: the lowest id takes the term.",
            "Every server waits the same fixed time, and the previous leader breaks any tie.",
            "Tied candidates share the term, and the cluster picks between them at the next commit.",
        ],
        apply: Some((
            "Five servers have election timeouts of 150, 180, 210, 240 and 300 ms, and the leader crashes at the same instant for all of them. Carry the election through: which server ends up leading, and what do the other four do?",
            &[
                "The 150 ms timer runs out first, so that server becomes a candidate while the other four are still waiting.",
                "It asks the others for their votes, and none of them has voted yet in the new term, so they grant them.",
                "With a majority it becomes leader and sends heartbeats straight away.",
                "The heartbeats reset the other four timers before they run out, so none of them starts an election.",
            ],
            "The server with the 150 ms timeout wins, and the other four never start an election of their own.",
        )),
    },
    SampleKc {
        slug: "log-matching",
        statement: "Entries with the same index and term hold the same command and are preceded by identical logs.",
        kind: KcKind::MentalModel,
        anchor: "If two entries in different logs have the same index and the same term, they hold the same command",
        rubric: [
            ("Matching needs the same index and the same term.", "the same index and the same term"),
            ("The append request carries the preceding entry's index and term, and a mismatch is refused.", "sending the index and term of the preceding entry with each append request"),
        ],
        misconception: Some((
            "same-command-is-enough",
            "Matching commands at one index mean the logs are identical.",
            "says that when the commands match at an index the logs must be identical up to there",
        )),
        open: [
            "A teammate argues that if two servers store an identical command at index 9, their logs must agree on everything up to index 9. What is wrong with that argument?",
            "A follower receives an append request, but the entry it holds just before the new ones came from a different term than the leader says. What does the follower do?",
            "Why can a leader be sure a follower's whole log agrees with its own after a single successful append, without comparing every entry?",
        ],
        narrow: [
            "Which two properties of an entry, taken together, identify it across different servers' logs?",
            "What does the leader attach to each append request so a follower can check the entry that comes just before the new ones?",
        ],
        retest: [
            "Why would sending a checksum of only the previous command be a weaker check than what Raft actually sends along with new entries?",
            "Two logs agree at index 12, where both entries were created in term 4. What can you conclude about indexes 1 through 11?",
        ],
        options: [
            "Entries match only if index and term both agree, and a follower rejects an append whose preceding entry differs.",
            "If the commands at one index are the same, the two logs are identical up to there.",
            "Entries match when their index agrees; the term is recorded only for elections.",
            "A follower accepts every append, and the leader repairs any mismatch later.",
        ],
        apply: None,
    },
    SampleKc {
        slug: "leader-completeness",
        statement: "Voters refuse candidates with a less up-to-date log, so a new leader holds every committed entry.",
        kind: KcKind::MentalModel,
        anchor: "a voter refuses its vote to a candidate whose log is less up to date than its own",
        rubric: [
            ("A voter refuses a candidate whose log is less up to date than its own.", "a voter refuses its vote to a candidate whose log is less up to date than its own"),
            ("The later last term wins; with equal last terms the longer log wins.", "The log whose last entry has the later term is more up to date"),
        ],
        misconception: Some((
            "higher-term-wins-vote",
            "A candidate with a higher term always gets the vote.",
            "says a higher term forces the other servers to grant their vote",
        )),
        open: [
            "A server was cut off for two terms and missed several committed entries. It rejoins and asks for votes with a higher term than anyone else. Will the others vote for it, and why?",
            "Candidate A's last entry is index 8 from term 3. Voter B's last entry is index 5 from term 4. Does B grant its vote, and on what basis?",
            "Why can a freshly elected Raft leader start serving without first copying missing committed entries from its followers?",
        ],
        narrow: [
            "When a voter compares its log with a candidate's, which part of each log does it look at first?",
            "Two logs end with entries from an identical term. What decides which of them counts as more current?",
        ],
        retest: [
            "A candidate's log ends at index 20 in term 2, and a voter's log ends at index 3 in term 5. Whose log is treated as more current, and what follows for the vote?",
            "What could happen to an entry that was already committed if voters handed out votes without comparing logs?",
        ],
        options: [
            "A voter refuses any candidate whose log is behind its own: later last term first, then the longer log.",
            "A candidate with a higher term always gets the vote, whatever its log holds.",
            "A voter backs whichever candidate asks first, and the new leader copies what it lacks.",
            "The longer log always wins the vote, whichever terms its entries come from.",
        ],
        apply: None,
    },
    SampleKc {
        slug: "commit-current-term",
        statement: "A leader commits by counting replicas only for entries of its own term; earlier entries commit indirectly.",
        kind: KcKind::Procedure,
        anchor: "An entry from an earlier term is never committed by counting replicas",
        rubric: [
            ("An entry from an earlier term is never committed by counting replicas.", "An entry from an earlier term is never committed by counting replicas"),
            ("Committing a current-term entry commits everything before it.", "Once an entry from the current term is committed, every entry before it is committed as well"),
        ],
        misconception: None,
        open: [
            "A new leader finds an entry from an older term stored on three of five servers. Can it declare that entry committed right away, and why?",
            "Why is it risky for a leader to treat an old-term entry as committed just because most servers hold a copy?",
            "A leader in term 5 replicates one of its own entries to a majority. What happens to the uncommitted entries from terms 3 and 4 that sit ahead of it in the log?",
        ],
        narrow: [
            "For which entries is a leader allowed to use a replica count as the reason to commit?",
            "After a leader commits an entry it created itself, what is the status of everything that sits ahead of that entry in the log?",
        ],
        retest: [
            "A leader takes over in term 6 and no client sends anything new. Why might older entries stay uncommitted for a while, and what would unblock them?",
            "What is the danger if a leader commits an entry from term 2 while it is leading term 4, purely on the number of copies?",
        ],
        options: [
            "A leader commits by replica count only its own term's entries; older ones commit along with them.",
            "Any entry stored on a majority is committed at once, whichever term it came from.",
            "A new leader discards entries from older terms and asks clients to send them again.",
            "Older entries commit only after every server, not just a majority, holds a copy.",
        ],
        apply: Some((
            "A leader in term 4 has entries from terms 2, 2 and 3 at indexes 1 to 3, each stored on three of five servers and none committed. It appends an entry of its own at index 4, which reaches three servers. Which of the four entries are now committed, and in what order did that become true?",
            &[
                "Indexes 1 to 3 are from earlier terms, so their three copies do not let the leader commit them by counting.",
                "Index 4 is from the leader's own term and is on a majority, so the leader commits it by counting replicas.",
                "Committing index 4 commits every entry before it, which takes indexes 1 to 3 with it.",
            ],
            "All four entries are committed together, and only once the term 4 entry is on a majority.",
        )),
    },
];

const SAMPLE_EDGES: [(&str, &str, f32); 7] = [
    ("quorum-intersection", "split-vote-prevention", 0.45),
    ("term-numbers", "split-vote-prevention", 0.35),
    ("term-numbers", "log-matching", 0.5),
    ("split-vote-prevention", "leader-completeness", 0.4),
    ("log-matching", "leader-completeness", 0.55),
    ("leader-completeness", "commit-current-term", 0.6),
    ("log-matching", "commit-current-term", 0.35),
];

/// The part of Raft each sample component belongs to.
fn sample_area(slug: &str) -> &'static str {
    match slug {
        "quorum-intersection" | "term-numbers" | "split-vote-prevention" => "Elections",
        _ => "The log",
    }
}

/// The built-in course: six components of Raft and how they depend on each
/// other. It is put through the extraction checks like any model's proposal.
pub fn sample_course() -> CourseContent {
    let text = ingest::clean(SAMPLE_SOURCE);
    let chunks = ingest::chunk(&text);
    let chunk_of = |quote: &str| chunks.iter().position(|c| guards::locate(&c.text, quote).is_some()).unwrap_or(0) as u32;
    let proposal = ExtractOut {
        title: SAMPLE_TITLE.into(),
        kcs: SAMPLE_KCS
            .iter()
            .map(|k| ExKc {
                slug: k.slug.into(),
                statement: k.statement.into(),
                kind: k.kind,
                area: sample_area(k.slug).into(),
                anchors: vec![Quote { chunk: chunk_of(k.anchor), quote: k.anchor.into() }],
                rubric: k.rubric.iter().map(|&(point, quote)| ExRubric { point: point.into(), chunk: chunk_of(quote), quote: quote.into() }).collect(),
                misconceptions: k.misconception.iter().map(|&(id, belief, tell)| ExMisconception { id: id.into(), belief: belief.into(), tell: tell.into() }).collect(),
            })
            .collect(),
        edges: SAMPLE_EDGES.iter().map(|&(p, d, weight)| ExEdge { prereq: p.into(), dependent: d.into(), weight }).collect(),
    };
    let x = guards::verify_extraction(&proposal, &chunks).unwrap_or_else(|faults| panic!("the built-in sample is not grounded in its own text: {faults:?}"));
    CourseContent { title: x.title, origin: SAMPLE_ORIGIN.into(), provenance: crate::course::SOURCE.into(), chunks, kcs: x.kcs, edges: x.edges }
}

/// Put a few days of study behind the sample course, ending before `now`,
/// so a first look at the app shows more than an empty graph. Nothing is
/// written by hand: a scripted learner sits the ordinary session, and the
/// engine records what follows from each answer.
pub fn study_history(store: &Store, course: &Course, now: Ts) -> Res<()> {
    const DAY: Ts = 86_400_000;
    /// How the first question of an episode is answered. Later ones are answered in full.
    #[derive(Clone, Copy, PartialEq)]
    enum First {
        Full,
        Half,
        Dunno,
    }
    use First::*;
    // (days ago, component, first answer). Left out on purpose: one component
    // placement finds known and nobody tests, and one never started.
    const PLAN: [(Ts, &str, First); 14] = [
        (9, "split-vote-prevention", Full),
        (9, "log-matching", Full),
        (8, "split-vote-prevention", Full),
        (8, "log-matching", Half),
        (6, "quorum-intersection", Full),
        (6, "split-vote-prevention", Full),
        (6, "log-matching", Full),
        (6, "leader-completeness", Dunno),
        (3, "quorum-intersection", Full),
        (3, "split-vote-prevention", Full),
        (3, "leader-completeness", Full),
        (1, "quorum-intersection", Full),
        (1, "split-vote-prevention", Full),
        (1, "leader-completeness", Half),
    ];
    let tutor = OfflineTutor::new();
    let mut ctl = Controller::open(store, course)?;
    let t = std::cell::Cell::new(now - 9 * DAY - 3_600_000);
    let mut clock = || {
        t.set(t.get() + 25_000);
        t.get()
    };
    let full = |kc: usize| course.content.kcs[kc].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");

    // Placement: the learner already knows three components. Passing the
    // dependent one lets the engine infer a prerequisite it never asked about.
    while ctl.state.mode == Mode::Placement {
        let mut cx = Cx { store, course, llm: &tutor, clock: &mut clock };
        let Step::Probe(q) = ctl.next(&mut cx)? else { break };
        if matches!(course.content.kcs[q.kc].slug.as_str(), "quorum-intersection" | "term-numbers" | "split-vote-prevention") {
            ctl.answer(&mut cx, &full(q.kc), None, 30_000)?;
        } else {
            ctl.give_up(&mut cx, 10_000)?;
        }
    }

    let mut day = 9;
    for (days_ago, slug, first) in PLAN {
        if days_ago != day {
            day = days_ago;
            t.set(now - days_ago * DAY);
        }
        let Some(kc) = course.content.kcs.iter().position(|k| k.slug == slug) else { continue };
        let mut cx = Cx { store, course, llm: &tutor, clock: &mut clock };
        // The engine may refuse a component whose prerequisites are not in place.
        let Ok(mut step) = ctl.practise(&mut cx, kc) else { continue };
        let mut asked = 0;
        for _ in 0..8 {
            let Step::Probe(q) = &step else {
                if matches!(step, Step::Idle { .. }) {
                    break;
                }
                step = ctl.next(&mut cx)?;
                continue;
            };
            asked += 1;
            let closed = match first {
                Dunno if asked == 1 => ctl.give_up(&mut cx, 15_000)?.closed,
                Half if asked == 1 => ctl.answer(&mut cx, &course.content.kcs[q.kc].rubric[0].point, Some(3), 40_000)?.closed,
                _ => ctl.answer(&mut cx, &full(q.kc), Some(4), 40_000)?.closed,
            };
            if closed.is_some() {
                break;
            }
            step = ctl.next(&mut cx)?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ tutor

/// See the module note. Stateless, so it can be shared between threads.
#[derive(Default)]
pub struct OfflineTutor;

impl OfflineTutor {
    pub fn new() -> Self {
        Self
    }
}

const FILLER: [&str; 34] = [
    "that", "this", "with", "from", "have", "does", "will", "when", "than", "then", "they", "their", "there", "which",
    "what", "each", "only", "into", "also", "must", "been", "were", "both", "your", "would", "could", "about",
    "because", "every", "other", "says", "given", "these", "those",
];

/// The words of `s` that carry its meaning, lower-cased, without repeats.
fn keywords(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in guards::tokens(s) {
        if w.chars().count() >= 4 && !FILLER.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The same word, give or take an ending.
fn same_word(a: &str, b: &str) -> bool {
    let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    shared >= 4 && shared >= a.chars().count().min(b.chars().count()).min(5)
}

/// How many of `wanted` the answer uses, and the stretch of the answer from
/// the first such word to the last.
fn overlap<'a>(answer: &'a str, wanted: &[String]) -> (usize, &'a str) {
    let words = guards::spans(answer);
    let found = wanted.iter().filter(|k| words.iter().any(|w| same_word(&w.2, k))).count();
    let mut used = words.iter().filter(|w| wanted.iter().any(|k| same_word(&w.2, k)));
    let window = match (used.next(), used.next_back()) {
        (Some(first), Some(last)) => &answer[first.0..last.1],
        (Some(only), None) => &answer[only.0..only.1],
        _ => "",
    };
    (found, window)
}

/// The text between two markers, each on a line of its own.
fn section<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
    let rest = text.split_once(from).map_or("", |p| p.1);
    rest.split_once(to).map_or(rest, |p| p.0)
}

fn grade(prompt: &str) -> Value {
    let (brief, tail) = prompt.split_once("\n<answer>\n").unwrap_or((prompt, ""));
    let answer = tail.rsplit_once("\n</answer>").map_or(tail, |p| p.0);

    let mut hits = Vec::new();
    let mut points = 0usize;
    for line in section(brief, "\nRubric:\n", "\nMisconceptions:\n").lines() {
        let Some((n, point)) = line.trim().split_once(". ") else { continue };
        let Ok(n) = n.parse::<u32>() else { continue };
        points += 1;
        let wanted = keywords(point);
        let need = wanted.len().div_ceil(3).max(2).min(wanted.len().max(1));
        let (found, quote) = overlap(answer, &wanted);
        if found >= need && guards::tokens(quote).len() >= 2 {
            hits.push(json!({ "point": n, "learner_quote": quote }));
        }
    }

    let mut misconception = Value::Null;
    for line in section(brief, "\nMisconceptions:\n", "\nQuestion:\n").lines() {
        let Some(rest) = line.trim().strip_prefix("- id ") else { continue };
        let Some((id, rest)) = rest.split_once(": ") else { continue };
        let belief = rest.split_once(" Tell: ").map_or(rest, |p| p.0);
        let wanted = keywords(belief);
        let need = (wanted.len() * 3).div_ceil(5).max(2);
        if overlap(answer, &wanted).0 >= need {
            misconception = json!(id);
            break;
        }
    }

    let lower = answer.to_lowercase();
    let reasons = ["because", "therefore", "so that", "which means", "since "].iter().filter(|w| lower.contains(*w)).count();
    let depth = match (reasons, answer.split_whitespace().count()) {
        (0, _) => 1,
        (1, n) if n < 30 => 2,
        _ => 3,
    };
    let correctness = if !misconception.is_null() || hits.is_empty() {
        "incorrect"
    } else if hits.len() == points {
        "correct"
    } else {
        "partial"
    };
    json!({
        "answer_completeness": if points == 0 { 0.0 } else { hits.len() as f64 / points as f64 },
        "needs_narrower_probe": correctness == "partial",
        "rubric_hits": hits,
        "contradiction": "",
        "misconception_hit": misconception,
        "correctness": correctness,
        "reasoning_depth": depth,
    })
}

/// A question from the sample's list that has not been asked yet, with the
/// component's answers to choose from if they were asked for. An empty
/// question for any other component: the checks reject it and the session
/// falls back to its fixed template, which is the honest thing to show.
fn probe(prompt: &str) -> Value {
    let statement = prompt.lines().find(|l| l.starts_with("Component (")).and_then(|l| l.split_once("): ")).map_or("", |p| p.1);
    let Some(kc) = SAMPLE_KCS.iter().find(|k| k.statement == statement) else { return json!({ "question": "", "correct": "", "distractors": [] }) };
    let asked: Vec<&str> = section(prompt, "\nAlready asked:\n", "\n\n").lines().filter_map(|l| l.trim().split_once(". ")).map(|p| p.1).collect();
    // Each sample concept has an ordered bank, with extra cases for recovery.
    // Never recycle a stem when the bank is exhausted.
    if prompt.contains("Exam stage ") && !prompt.contains("Exam stage 0:") {
        let bank = include_str!("exam.txt").lines().skip_while(|l| *l != kc.slug).skip(1)
            .take_while(|l| l.contains('|'));
        for row in bank {
            let fields: Vec<_> = row.split('|').collect();
            if asked.contains(&fields[0]) { continue; }
            let distractors: Vec<_> = fields[2..].iter().map(|text| json!({"text": text, "misconception": null})).collect();
            return json!({"question": fields[0], "correct": fields[1], "distractors": distractors});
        }
        return json!({"question": "", "correct": "", "distractors": []});
    }
    let order: [&[&str]; 3] = if prompt.contains("has just been shown the source text") {
        [&kc.retest, &kc.open, &kc.narrow]
    } else if prompt.contains("A narrower question is requested") {
        [&kc.narrow, &kc.retest, &kc.open]
    } else {
        [&kc.open, &kc.retest, &kc.narrow]
    };
    let question = order.iter().flat_map(|list| list.iter()).find(|q| !asked.contains(q)).copied().unwrap_or("");
    // A procedure has one case to carry out. Once that has been asked, an
    // ordinary question goes back with nothing worked: the checks keep the
    // question and it is marked like any other.
    if prompt.starts_with("Question type: apply\n") && !prompt.contains(roles::CHOICES_REQUESTED) {
        return match kc.apply.filter(|a| !asked.contains(&a.0) && !prompt.contains("A narrower question is requested")) {
            Some((case, steps, result)) => json!({ "question": case, "steps": steps, "result": result }),
            None => json!({ "question": question, "steps": [], "result": "" }),
        };
    }
    if !prompt.contains(roles::CHOICES_REQUESTED) {
        return json!({ "question": question });
    }
    let distractors: Vec<Value> = kc.options[1..]
        .iter()
        .enumerate()
        .map(|(i, text)| json!({ "text": text, "misconception": kc.misconception.filter(|_| i == 0).map(|m| m.0) }))
        .collect();
    json!({ "question": question, "correct": kc.options[0], "distractors": distractors })
}

/// The key points in a row, resting on the passage's own first sentence. Not
/// an analogy, but it is honest about being the same thing said plainly.
fn explain(prompt: &str) -> Value {
    let quoted = |l: &str| l.trim().strip_prefix('"').and_then(|l| l.strip_suffix('"')).map(str::to_string);
    let passage: Vec<String> = section(prompt, "\nPassage:\n", "\n\nKey points:\n").lines().filter_map(quoted).collect();
    let points: Vec<&str> = section(prompt, "\nKey points:\n", "\n\n").lines().filter_map(|l| l.trim().strip_prefix("- ")).collect();
    let worked = prompt.contains("Style: worked_example");
    let lead = if worked { "Take it one step at a time." } else { "Here is the same idea in plainer words." };
    let close = "Each of those steps is in the passage above, which is still the text to go by: this is only another way in to it.";
    json!({ "explanation": format!("{lead} {} {close}", points.join(" ")), "grounding": passage.into_iter().take(1).collect::<Vec<_>>() })
}

/// Keep identifiers independent of any display wording.
fn note_stem(sentence: &str) -> String {
    let mut stem = keywords(sentence).into_iter()
        .map(|w| w.chars().filter(char::is_ascii_alphanumeric).collect::<String>())
        .filter(|w| !w.is_empty()).take(3).collect::<Vec<_>>().join("-");
    stem.truncate(58);
    stem.trim_end_matches('-').to_string()
}

/// The key points again, if the question shares a word with the passage or
/// with them; otherwise the passage does not answer it. No more than that
/// can be said without reading the question.
fn answer(prompt: &str) -> Value {
    let quoted = |l: &str| l.trim().strip_prefix('"').and_then(|l| l.strip_suffix('"')).map(str::to_string);
    let passage: Vec<String> = section(prompt, "\nPassage:\n", "\n\nKey points:\n").lines().filter_map(quoted).collect();
    let points: Vec<&str> = section(prompt, "\nKey points:\n", "\n\n").lines().filter_map(|l| l.trim().strip_prefix("- ")).collect();
    let question = section(prompt, "\n<question>\n", "\n</question>");
    let about = keywords(&format!("{} {}", passage.join(" "), points.join(" ")));
    if overlap(question, &about).0 == 0 {
        return json!({ "in_passage": false, "answer": "", "grounding": [] });
    }
    json!({
        "in_passage": true,
        "answer": format!("The passage puts it this way. {} That is as far as the offline sample can take a question: it repeats what the source says.", points.join(" ")),
        "grounding": passage.into_iter().take(1).collect::<Vec<_>>(),
    })
}

/// Preserve the offline chain, using only answerable source sentences.
/// When two facts would ask the same question with different answers,
/// withhold both. Never select a key just because it came first.
fn extract(prompt: &str) -> Value {
    let body = prompt.split_once("\n\nYour previous output was rejected").map_or(prompt, |p| p.0);
    let mut kcs: Vec<Value> = Vec::new();
    let mut slugs: Vec<String> = Vec::new();
    // Reserve legacy slugs before filtering or considering shorter facts.
    // Course storage, old anchors and ordered prerequisite edges are untouched.
    let mut reserved = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    for part in body.split("\n[chunk ").skip(1) {
        let Some((n, text)) = part.split_once("]\n") else { continue };
        let Ok(n) = n.parse::<u32>() else { continue };
        for sentence in source::sentences(text) {
            let words = guards::tokens(sentence).len();
            if !(4..=60).contains(&words) { continue }
            candidates.push((words < 8, n, sentence));
        }
    }
    candidates.sort_by_key(|c| c.0);
    let mut seen = std::collections::BTreeMap::new();
    let mut accepted = Vec::new();
    for (_, n, sentence) in candidates {
        let stem = note_stem(sentence);
        let index = reserved.len() + 1;
        let mut slug = if stem.is_empty() { format!("idea-{index}") } else { stem };
        if reserved.contains(&slug) {
            slug = format!("{slug}-{index}");
        }
        reserved.insert(slug.clone());
        let Some(fact) = source::parse(sentence) else { continue };
        let key = fact.question.to_lowercase();
        if let Some(previous) = seen.get_mut(&key) {
            if *previous != Some(sentence) { *previous = None; }
            continue;
        }
        seen.insert(key.clone(), Some(sentence));
        accepted.push((key, slug, n, sentence));
    }
    for (key, slug, n, sentence) in accepted {
        if kcs.len() >= 8 { break; }
        if seen[&key].is_none() { continue; }
        slugs.push(slug.clone());
        kcs.push(json!({
            "slug": slug, "statement": sentence, "kind": "fact",
            "anchors": [{ "chunk": n, "quote": sentence }],
            "rubric": [{ "point": sentence, "chunk": n, "quote": sentence }],
            "misconceptions": [],
        }));
    }
    let edges: Vec<Value> = slugs.windows(2).map(|w| json!({ "prereq": w[0], "dependent": w[1], "weight": 0.4 })).collect();
    json!({ "title": "", "kcs": kcs, "edges": edges })
}

impl Llm for OfflineTutor {
    fn offline_notes(&self) -> bool { true }

    fn complete(&self, req: &Request) -> Result<Value, LlmError> {
        match req.role {
            Role::Prober => Ok(probe(req.user)),
            Role::Grader => Ok(grade(req.user)),
            Role::Extractor => Ok(extract(req.user)),
            Role::Explainer if req.user.contains("\nLearner's question:\n") => Ok(answer(req.user)),
            Role::Explainer => Ok(explain(req.user)),
            Role::Video | Role::VideoAsk => Err(LlmError::video_config()),
            // Whatever is named, one course is what the sample can offer.
            Role::Scoper => Ok(json!({ "broad": false, "modules": [] })),
            // It cannot judge whether two statements say the same thing.
            Role::Matcher => Ok(json!({ "matches": [] })),
            Role::Sorter => Err(LlmError::Config("the offline sample cannot sort a course into areas. Choose a model in Settings.".into())),
            Role::Primer => Err(LlmError::Config(
                "the offline sample cannot write a source from a topic. Add a text file or a URL instead, or choose a model in Settings.".into(),
            )),
        }
    }

    fn describe(&self) -> String {
        DESCRIPTION.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meno_core::evidence::{RatingCfg, Verdict};
    use meno_core::{KcGraph, ProbeKind};

    #[test]
    fn each_procedure_has_a_case_that_passes_the_checks_and_nothing_else_does() {
        let c = sample_course();
        for (i, k) in SAMPLE_KCS.iter().enumerate() {
            assert_eq!(k.apply.is_some(), k.kind == KcKind::Procedure, "{}", k.slug);
            let Some((question, steps, result)) = k.apply else { continue };
            assert_eq!(guards::check_probe(question, &c.kcs[i], &c.chunks, &[]), Vec::<String>::new(), "{}", k.slug);
            let out = crate::llm::schema::ApplyProbeOut { question: question.into(), steps: steps.iter().map(|s| s.to_string()).collect(), result: result.into() };
            assert_eq!(guards::verify_worked(&out, false).err(), None, "{}", k.slug);
        }
    }

    #[test]
    fn the_sample_is_grounded_and_its_graph_runs_prerequisites_first() {
        let c = sample_course();
        assert_eq!((c.kcs.len(), c.edges.len()), (6, 7));
        for kc in &c.kcs {
            assert_eq!(kc.spans(&c.chunks).len(), 1, "{}", kc.slug);
            assert_eq!(kc.rubric.len(), 2);
        }
        let graph = KcGraph::new(c.kcs.len(), &c.edges).unwrap();
        let order: Vec<&str> = graph.topo().iter().map(|&k| c.kcs[k].slug.as_str()).collect();
        assert_eq!(order.last(), Some(&"commit-current-term"));
        assert!(graph.parents(0).is_empty() && graph.parents(1).is_empty());
    }

    #[test]
    fn every_listed_question_passes_the_checks_a_model_question_must_pass() {
        let c = sample_course();
        for (kc, sample) in c.kcs.iter().zip(&SAMPLE_KCS) {
            let all: Vec<String> = sample.open.iter().chain(&sample.narrow).chain(&sample.retest).map(|q| q.to_string()).collect();
            for (i, q) in all.iter().enumerate() {
                // Each is checked against all the others as if they had been asked before it.
                let prior: Vec<String> = all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| p.clone()).collect();
                let faults = guards::check_probe(q, kc, &c.chunks, &prior);
                assert!(faults.is_empty(), "{}: {q}\n{faults:?}", kc.slug);
            }
        }
    }

    #[test]
    fn the_answers_offered_pass_the_checks_under_every_question_they_can_come_with() {
        use crate::llm::schema::{ChoiceProbeOut, Distractor};
        let c = sample_course();
        for (kc, sample) in c.kcs.iter().zip(&SAMPLE_KCS) {
            for question in sample.open.iter().chain(&sample.narrow).chain(&sample.retest) {
                let offered = ChoiceProbeOut {
                    question: question.to_string(),
                    correct: sample.options[0].into(),
                    distractors: sample.options[1..].iter().enumerate().map(|(i, t)| Distractor { text: t.to_string(), misconception: sample.misconception.filter(|_| i == 0).map(|m| m.0.to_string()) }).collect(),
                };
                let choices = guards::verify_choices(&offered, kc, &c.chunks).unwrap_or_else(|faults| panic!("{}: {question}\n{faults:?}", kc.slug));
                assert_eq!(choices.options[choices.correct], sample.options[0]);
                // The wrong answer a listed misconception leads to is marked as showing it.
                assert_eq!(choices.misconceptions.iter().flatten().count(), usize::from(sample.misconception.is_some()), "{}", kc.slug);
            }
        }
    }

    #[test]
    fn exam_bank_is_fresh_and_never_falls_back_to_writing() {
        let c = sample_course();
        for kc in &c.kcs {
            let mut prior = vec![];
            let mut keys = vec![];
            for i in 0..8 {
                let ctx = roles::ProbeCtx {
                    kc, chunks: &c.chunks, kind: ProbeKind::Predict, prerequisites: vec![],
                    active_misconceptions: vec![], narrower: i == 1, missing: vec![], retest: false,
                    level: 0, stability_days: None, retrievability: None, lapses: 0, prior: &prior, choices: true,
                };
                let result = roles::probe_for_goal(&OfflineTutor::new(), &ctx, Some((i+1).min(4)), &keys);
                if i == 7 { assert!(result.is_err()); break; }
                let q = result.unwrap_or_else(|e| panic!("{} row {i}: {e}", kc.slug));
                let options = q.choices.unwrap();
                assert_eq!(options.options.len(), 4);
                keys.push(options.options[options.correct].clone());
                prior.push(q.question);
            }
        }
    }

    #[test]
    fn questions_are_not_repeated_and_run_out_into_the_template() {
        let c = sample_course();
        let tutor = OfflineTutor::new();
        let kc = &c.kcs[0];
        let mut prior: Vec<String> = Vec::new();
        for round in 0..9 {
            let ctx = roles::ProbeCtx {
                kc,
                chunks: &c.chunks,
                kind: ProbeKind::Predict,
                prerequisites: vec![],
                active_misconceptions: vec![],
                narrower: round == 1,
                missing: vec![],
                retest: round == 2,
                level: 0,
                stability_days: None,
                retrievability: None,
                lapses: 0,
                prior: &prior,
                // Asking for answers to choose from changes nothing about the question.
                choices: round % 2 == 0,
            };
            let asked = roles::probe(&tutor, &ctx).unwrap();
            assert_eq!(asked.fallback, round >= 7, "round {round}: {}", asked.question);
            assert_eq!(asked.choices.is_some(), ctx.choices && !asked.fallback, "round {round}: {:?}", asked.rejected);
            if !asked.fallback {
                assert!(!prior.contains(&asked.question));
            }
            match round {
                1 => assert_eq!(asked.question, SAMPLE_KCS[0].narrow[0]),
                2 => assert_eq!(asked.question, SAMPLE_KCS[0].retest[0]),
                _ => {}
            }
            prior.push(asked.question);
        }
    }

    #[test]
    fn grades_follow_the_words_and_survive_verification() {
        let c = sample_course();
        let tutor = OfflineTutor::new();
        let verdict = |kc: usize, answer: &str| {
            let (graded, _) = roles::grade(&tutor, SAMPLE_KCS[kc].open[0], answer, &c.kcs[kc], &c.chunks, 0.7, None).unwrap();
            assert!(!graded.overclaimed, "the offline grader only quotes the learner: {:?}", graded.notes);
            (graded.evidence.verdict(&RatingCfg::default()), graded.hits, graded.evidence.misconception)
        };
        let full = "Each server chooses its election timeout at random from a fixed range, so the server whose timer expires first asks for votes and wins before the others time out.";
        assert_eq!(verdict(2, full), (Verdict::Pass, vec![0, 1], None));
        assert_eq!(verdict(2, "Each server picks a random election timeout from a range."), (Verdict::Vague, vec![0], None));
        assert_eq!(verdict(2, "I think the network sorts it out eventually."), (Verdict::Wrong, vec![], None));
        let belief = "The split vote is settled by a fixed priority: the server with the lowest id wins.";
        assert_eq!(verdict(2, belief).2, Some(0));
        assert_eq!(verdict(2, belief).0, Verdict::Wrong);
    }
}
