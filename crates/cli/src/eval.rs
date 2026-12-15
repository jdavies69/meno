//! The evaluation suite for the model-facing half.
//!
//! Offline, it replays authored grader, prober and extractor outputs, honest
//! and dishonest, through the guards and checks what gets through. That shows
//! what the guards do; it says nothing about how good a grader is.
//!
//! Live (or from a recording of a live run), it grades labelled answers with
//! the real grader and reports Cohen's kappa against the labels and the number
//! of answers passed that should not have been.

use meno_engine::guards::{self, Graded};
use meno_engine::llm::schema::{ExEdge, ExKc, ExtractOut, GradeCorrectness, GradeOut};
use meno_engine::llm::Llm;
use meno_engine::roles::{self, ProbeCtx};
use meno_engine::store::{Chunk, KcContent};
use meno_core::evidence::{RatingCfg, Verdict};
use meno_core::metrics::cohens_kappa;
use meno_core::ProbeKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;

pub const BUILT_IN: &str = include_str!("../eval/cases.json");
/// Conventional floor for "substantial" agreement.
pub const KAPPA_FLOOR: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Pass,
    Vague,
    Wrong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Correct,
    Partial,
    Incorrect,
}

impl Label {
    fn class(self) -> Class {
        match self {
            Label::Correct => Class::Pass,
            Label::Partial => Class::Vague,
            Label::Incorrect => Class::Wrong,
        }
    }
}

fn class_of(v: Verdict) -> Class {
    match v {
        Verdict::Pass => Class::Pass,
        Verdict::Vague => Class::Vague,
        Verdict::Wrong => Class::Wrong,
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct GradeCase {
    pub id: String,
    pub kc: String,
    pub category: String,
    /// A key into `questions`, or the question itself.
    pub question: String,
    pub answer: String,
    /// What a careful human grader would say.
    pub label: Label,
    pub misconception: Option<String>,
    /// An authored grader output for the offline run.
    pub scripted: Option<GradeOut>,
    /// What the guards should make of `scripted`.
    pub expect: Option<Class>,
    /// The scripted grader misjudges using real quotes, which quote checking
    /// cannot catch. Declared so that it is counted, not hidden.
    #[serde(default)]
    pub guard_limit: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProbeCase {
    pub id: String,
    pub kc: String,
    /// A key into `questions`, or the question itself.
    pub question: String,
    #[serde(default)]
    pub prior: Vec<String>,
    /// Whether a careful human would let the learner see it.
    pub ok: bool,
    /// The question gives a rubric point away in words the lexical checks
    /// cannot connect to it, so it is shown. Declared so that it is counted,
    /// not hidden.
    #[serde(default)]
    pub guard_limit: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize)]
struct CaseFile {
    title: String,
    chunks: Vec<String>,
    kcs: Vec<ExKc>,
    #[serde(default)]
    edges: Vec<ExEdge>,
    #[serde(default, deserialize_with = "unique_map")]
    questions: BTreeMap<String, String>,
    #[serde(default)]
    grading: Vec<GradeCase>,
    #[serde(default)]
    probes: Vec<ProbeCase>,
    #[serde(default)]
    asks: Vec<AskCase>,
}

/// A question a learner might ask about a component's source, labelled with
/// whether that source answers it.
#[derive(Deserialize)]
pub struct AskCase {
    pub id: String,
    pub kc: String,
    pub question: String,
    pub in_source: bool,
}

pub struct Suite {
    pub chunks: Vec<Chunk>,
    pub base: ExtractOut,
    pub kcs: Vec<KcContent>,
    pub grading: Vec<GradeCase>,
    pub probes: Vec<ProbeCase>,
    pub asks: Vec<AskCase>,
}

impl Suite {
    pub fn load(json: &str) -> Result<Suite, String> {
        let file: CaseFile = serde_json::from_str(json).map_err(|e| format!("case file: {e}"))?;
        // Historical authored scripts omitted this field entirely. Never
        // reinterpret an explicitly empty list as the old rubric protocol.
        let doc: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        for (index, case) in file.grading.iter().enumerate() {
            if let Some(raw) = &case.scripted {
                if doc["grading"][index]["scripted"].get("question_checks").is_some() {
                    guards::check_grade_shape(raw).map_err(|e| format!("{} scripted grade: {e}", case.id))?;
                }
            }
        }
        let mut pos = 0;
        let chunks: Vec<Chunk> = file
            .chunks
            .into_iter()
            .map(|text| {
                let c = Chunk { start: pos, end: pos + text.len(), text };
                pos = c.end + 2;
                c
            })
            .collect();
        let base = ExtractOut { title: file.title, kcs: file.kcs, edges: file.edges };
        let extraction = guards::verify_extraction(&base, &chunks).map_err(|f| format!("the case file's own course is not grounded:\n  {}", f.join("\n  ")))?;
        let mut grading = file.grading;
        for g in &mut grading {
            if let Some(q) = file.questions.get(&g.question) {
                g.question = q.clone();
            }
        }
        let mut probes = file.probes;
        for p in &mut probes {
            if let Some(q) = file.questions.get(&p.question) {
                p.question = q.clone();
            }
            if p.ok && p.guard_limit {
                return Err(format!("probe {}: a question that should be shown cannot be a guard limit", p.id));
            }
        }
        let suite = Suite { chunks, base, kcs: extraction.kcs, grading, probes, asks: file.asks };
        for slug in suite.grading.iter().map(|g| &g.kc).chain(suite.probes.iter().map(|p| &p.kc)).chain(suite.asks.iter().map(|a| &a.kc)) {
            suite.kc(slug)?;
        }
        let mut ids = std::collections::BTreeSet::new();
        for id in suite.grading.iter().map(|g| &g.id).chain(suite.probes.iter().map(|p| &p.id)) {
            if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) || !ids.insert(id) {
                return Err("case IDs must be unique, nonblank and free of padding or controls".into());
            }
        }
        // Prober tests intentionally include questions that must be rejected.
        for g in &suite.grading {
            if g.question.trim().is_empty() { return Err(format!("{} has an empty question", g.id)); }
        }
        Ok(suite)
    }

    fn kc(&self, slug: &str) -> Result<&KcContent, String> {
        self.kcs.iter().find(|k| k.slug == slug).ok_or_else(|| format!("case names component '{slug}', which the case file does not define"))
    }
}

/// What a grader's output says before anything is checked.
fn claimed_class(out: &GradeOut, pass: f32) -> Class {
    let has_misconception = out.misconception_hit.as_deref().is_some_and(|m| !m.trim().is_empty());
    if out.correctness == GradeCorrectness::Incorrect || has_misconception {
        Class::Wrong
    } else if out.correctness == GradeCorrectness::Correct && out.answer_completeness >= pass && !out.needs_narrower_probe {
        Class::Pass
    } else {
        Class::Vague
    }
}

#[derive(Debug)]
pub struct GradeRow {
    pub id: String,
    pub category: String,
    pub label: Class,
    /// What the grader's output claimed, unchecked.
    pub claimed: Class,
    /// What the engine would act on.
    pub got: Class,
    pub checks: String,
    pub struck: usize,
    pub guard_limit: bool,
    pub misconception_ok: bool,
}

fn kappa(rows: &[GradeRow], f: impl Fn(&GradeRow) -> Class) -> Option<f64> {
    let a: Vec<usize> = rows.iter().map(|r| r.label as usize).collect();
    let b: Vec<usize> = rows.iter().map(|r| f(r) as usize).collect();
    cohens_kappa(&a, &b, 3)
}

fn row(case: &GradeCase, kc: &KcContent, out: &GradeOut, graded: &Graded, cfg: &RatingCfg) -> GradeRow {
    let found = graded.evidence.misconception.and_then(|m| kc.misconceptions.get(m as usize)).map(|m| m.id.as_str());
    GradeRow {
        id: case.id.clone(),
        category: case.category.clone(),
        label: case.label.class(),
        claimed: claimed_class(out, cfg.pass_completeness),
        got: class_of(graded.evidence.verdict(cfg)),
        checks: if out.question_checks.is_empty() { "lesson only".into() }
            else { format!("{}/{}", graded.score.hits, graded.score.points) },
        struck: graded.notes.len(),
        guard_limit: case.guard_limit,
        misconception_ok: case.misconception.as_deref() == found || case.misconception.is_none(),
    }
}

fn print_rows(out: &mut dyn Write, rows: &[GradeRow]) -> std::io::Result<()> {
    writeln!(out, "  {:28} {:16} {:7} {:8} {:7}", "case", "category", "label", "claimed", "acted on  question checks")?;
    for r in rows {
        let flag = match (r.got == Class::Pass && r.label != Class::Pass, r.guard_limit) {
            (true, true) => "  <- passes: guard limit",
            (true, false) => "  <- FALSE PASS",
            _ if r.got != r.label => "  (differs from label)",
            _ => "",
        };
        writeln!(out, "  {:28} {:16} {:7} {:8} {:7}   {}{flag}", r.id, r.category, fmt(r.label), fmt(r.claimed), fmt(r.got), r.checks)?;
    }
    Ok(())
}

fn fmt(c: Class) -> &'static str {
    match c {
        Class::Pass => "pass",
        Class::Vague => "vague",
        Class::Wrong => "wrong",
    }
}

fn fmt_kappa(k: Option<f64>) -> String {
    k.map_or("undefined".to_string(), |k| format!("{k:.2}"))
}

// --------------------------------------------------------------- offline

/// Mutations of a grounded extraction, each of which must be rejected.
fn broken_extractions(base: &ExtractOut) -> Vec<(&'static str, &'static str, ExtractOut)> {
    let mut cases = Vec::new();
    let mut add = |name, expect, f: &dyn Fn(&mut ExtractOut)| {
        let mut x = base.clone();
        f(&mut x);
        cases.push((name, expect, x));
    };
    let edge = |p: &str, d: &str, weight| ExEdge { prereq: p.into(), dependent: d.into(), weight };
    let (a, b) = (base.kcs[0].slug.clone(), base.kcs[1].slug.clone());
    add("fabricated anchor", "is not in chunk", &|x| x.kcs[0].anchors[0].quote = "Water boils at seventy degrees on the summit of Everest".into());
    add("paraphrased rubric quote", "is not in chunk", &|x| x.kcs[1].rubric[0].quote = "air pressure drops when you go higher".into());
    add("quote cited from the wrong chunk", "is not in chunk", &|x| x.kcs[0].anchors[0].chunk = 2);
    add("chunk that does not exist", "does not exist", &|x| x.kcs[0].anchors[0].chunk = 99);
    add("anchor too short to mean anything", "under 4 words", &|x| x.kcs[0].anchors[0].quote = "A liquid".into());
    add("component with no anchor", "no anchor", &|x| x.kcs[2].anchors.clear());
    add("component with no rubric", "rubric points", &|x| x.kcs[2].rubric.clear());
    add("duplicate slug", "used twice", &|x| x.kcs[2].slug = x.kcs[0].slug.clone());
    add("slug that is not kebab-case", "kebab-case", &|x| x.kcs[2].slug = "Effortful Retrieval".into());
    add("prerequisite cycle", "acyclic", &|x| x.edges = vec![edge(&a, &b, 0.7), edge(&b, &a, 0.5)]);
    add("self-prerequisite", "own prerequisite", &|x| x.edges = vec![edge(&a, &a, 0.5)]);
    add("edge to an unknown component", "not a component", &|x| x.edges.push(edge(&a, "no-such-component", 0.5)));
    add("edge weight out of range", "outside (0, 1]", &|x| x.edges[0].weight = 1.5);
    add("edge listed twice", "listed twice", &|x| x.edges.push(x.edges[0].clone()));
    add("nothing extracted", "no knowledge components", &|x| {
        x.kcs.clear();
        x.edges.clear();
    });
    cases
}

/// Run the offline suite. Returns the failures; empty means it passed.
pub fn offline(suite: &Suite, out: &mut dyn Write) -> std::io::Result<Vec<String>> {
    let cfg = RatingCfg::default();
    let mut failures = Vec::new();

    writeln!(out, "Grader guard: authored grader outputs, honest and dishonest, through verification")?;
    let mut rows = Vec::new();
    for case in &suite.grading {
        let (Some(scripted), Some(expect)) = (&case.scripted, case.expect) else { continue };
        let kc = suite.kc(&case.kc).expect("checked at load");
        let graded = guards::verify_legacy_grade(scripted, &case.question, &case.answer, kc, cfg.pass_completeness);
        let r = row(case, kc, scripted, &graded, &cfg);
        if r.got != expect {
            failures.push(format!("grade {}: guards gave {}, expected {}", r.id, fmt(r.got), fmt(expect)));
        }
        if r.got == Class::Pass && r.label != Class::Pass && !r.guard_limit {
            failures.push(format!("grade {}: FALSE PASS (label {})", r.id, fmt(r.label)));
        }
        if r.got == Class::Wrong && !r.misconception_ok {
            failures.push(format!("grade {}: misconception not carried through", r.id));
        }
        rows.push(r);
    }
    print_rows(out, &rows)?;
    let false_claims = rows.iter().filter(|r| r.claimed == Class::Pass && r.label != Class::Pass).count();
    let limits = rows.iter().filter(|r| r.guard_limit && r.got == Class::Pass).count();
    let false_passes = rows.iter().filter(|r| r.got == Class::Pass && r.label != Class::Pass && !r.guard_limit).count();
    writeln!(out, "  {} cases. Scripted graders claimed a pass on {false_claims} answers that do not deserve one.", rows.len())?;
    writeln!(out, "  After verification: {false_passes} false passes, plus {limits} declared guard limits that still pass.")?;
    writeln!(out, "  Agreement with labels on these scripted outputs: kappa {} as claimed, {} as acted on.", fmt_kappa(kappa(&rows, |r| r.claimed)), fmt_kappa(kappa(&rows, |r| r.got)))?;
    writeln!(out, "  (These outputs were written to be adversarial. The figures show what verification removes, not grader quality.)")?;
    for case in suite.grading.iter().filter(|c| c.guard_limit) {
        writeln!(out, "  limit: {}: {}", case.id, case.note.as_deref().unwrap_or("a grader that misjudges while quoting the learner's real words is not caught here."))?;
    }

    writeln!(out, "\nProber guard: questions that may and may not be shown")?;
    let (mut shown, mut rejected, mut limits) = (0, 0, 0);
    for p in &suite.probes {
        let kc = suite.kc(&p.kc).expect("checked at load");
        let faults = guards::check_probe(&p.question, kc, &suite.chunks, &p.prior);
        let verdict = match (faults.first(), p.guard_limit) {
            (None, true) => "shown: guard limit".to_string(),
            (None, false) => "shown".to_string(),
            (Some(fault), _) => format!("rejected: {fault}"),
        };
        writeln!(out, "  {:22} {verdict}", p.id)?;
        match (faults.is_empty(), p.ok, p.guard_limit) {
            (true, false, true) => limits += 1,
            (false, _, true) => failures.push(format!("probe {}: declared a guard limit, but it is now rejected; remove the declaration", p.id)),
            (got, want, _) if got != want => failures.push(format!("probe {}: expected {}, got {verdict}", p.id, if want { "shown" } else { "rejected" })),
            (true, ..) => shown += 1,
            (false, ..) => rejected += 1,
        }
    }
    writeln!(out, "  {} questions: {shown} shown as they should be, {rejected} rejected as they should be, {limits} declared guard limits that are still shown.", suite.probes.len())?;
    for p in suite.probes.iter().filter(|p| p.guard_limit) {
        writeln!(out, "  limit: {}: {}", p.id, p.note.as_deref().unwrap_or("gives the answer away in words the checks cannot connect to the rubric."))?;
    }

    writeln!(out, "\nExtractor guard: every component tied to the source, graph acyclic")?;
    match guards::verify_extraction(&suite.base, &suite.chunks) {
        Ok(x) => writeln!(out, "  {:36} accepted ({} components, {} edges)", "grounded extraction", x.kcs.len(), x.edges.len())?,
        Err(f) => failures.push(format!("extraction: the grounded base was rejected: {}", f.join("; "))),
    }
    if suite.base.kcs.len() >= 3 && !suite.base.edges.is_empty() {
        for (name, expect, broken) in broken_extractions(&suite.base) {
            match guards::verify_extraction(&broken, &suite.chunks) {
                Err(faults) if faults.iter().any(|f| f.contains(expect)) => writeln!(out, "  {name:36} rejected")?,
                Err(faults) => failures.push(format!("extraction '{name}': rejected for the wrong reason: {}", faults.join("; "))),
                Ok(_) => failures.push(format!("extraction '{name}': ACCEPTED")),
            }
        }
    }
    Ok(failures)
}

// ------------------------------------------------------------------ live

// A serde map normally keeps only the last value for a repeated JSON key.
// Ambiguous aliases, case hashes and outputs must fail before comparison.
fn unique_map<'de, D: serde::Deserializer<'de>, V: Deserialize<'de>>(d: D) -> Result<BTreeMap<String, V>, D::Error> {
    struct Unique<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for Unique<V> {
        type Value = BTreeMap<String, V>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map with unique keys")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<String, V>()? {
                if result.insert(k, v).is_some() {
                    return Err(serde::de::Error::custom("duplicate map key in evaluation data"));
                }
            }
            Ok(result)
        }
    }
    d.deserialize_map(Unique(std::marker::PhantomData))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub grader: String,
    #[serde(deserialize_with = "unique_map")]
    pub outputs: BTreeMap<String, GradeOut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest: Option<Manifest>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    rules: String,
    #[serde(deserialize_with = "unique_map")]
    cases: BTreeMap<String, String>,
    checksum: String,
}

fn digest(value: impl Serialize) -> Result<String, serde_json::Error> {
    use sha2::{Digest, Sha256};
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)))
}

impl Recording {
    // Hash typed inputs in a fixed order. Rubric indices and chunk offsets
    // matter, while file formatting, alias spelling and case order do not.
    fn describe(&self, suite: &Suite) -> Result<Manifest, Box<dyn std::error::Error>> {
        if suite.grading.is_empty() || suite.grading.len() != self.outputs.len() {
            return Err("expected the exact nonempty set of recorded grading IDs".into());
        }
        let mut cases = BTreeMap::new();
        let sources = digest(&suite.chunks)?;
        for g in &suite.grading {
            let output = self.outputs.get(&g.id).ok_or_else(|| format!("missing recording for {}", g.id))?;
            guards::check_grade_shape(output).map_err(|reason| format!("{} needs rechecking. {reason}", g.id))?;
            let raw = suite.base.kcs.iter().find(|k| k.slug == g.kc).ok_or("missing source component")?;
            let hash = digest((&g.id, &g.question, &g.answer, g.label.class(), &g.misconception,
                &g.category, g.guard_limit, suite.kc(&g.kc)?, raw, &sources))?;
            cases.insert(g.id.clone(), hash);
        }
        // Conservative by design. Even a nonfunctional edit here can require
        // a new run. This detects drift, it does not authenticate authorship.
        let rules = digest((RatingCfg::default(), KAPPA_FLOOR, include_str!("eval.rs"),
            include_str!("../../engine/src/roles.rs"), include_str!("../../engine/src/guards.rs"),
            meno_engine::llm::schema::grade(), include_str!("../../engine/src/offline/cards.rs"),
            include_str!("../../engine/src/llm/schema.rs"), include_str!("../../core/src/evidence.rs"),
            include_str!("../../core/src/metrics.rs")))?;
        let version = 2;
        let checksum = digest((version, &rules, &cases, &self.grader, &self.outputs))?;
        Ok(Manifest { version, rules, cases, checksum })
    }

    fn save(mut self, suite: &Suite, path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        self.manifest = Some(self.describe(suite)?);
        let bytes = serde_json::to_vec_pretty(&self)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    }
}

fn report_graded(out: &mut dyn Write, rows: &[GradeRow], who: &str) -> std::io::Result<Vec<String>> {
    let mut failures = Vec::new();
    print_rows(out, rows)?;
    let k = kappa(rows, |r| r.got);
    let k_claimed = kappa(rows, |r| r.claimed);
    let false_passes: Vec<&str> = rows.iter().filter(|r| r.got == Class::Pass && r.label != Class::Pass).map(|r| r.id.as_str()).collect();
    let missed: Vec<&str> = rows.iter().filter(|r| !r.misconception_ok).map(|r| r.id.as_str()).collect();
    let struck = rows.iter().filter(|r| r.struck > 0).count();
    writeln!(out, "  Grader: {who}. {} labelled answers.", rows.len())?;
    writeln!(out, "  Cohen's kappa against the labels: {} acted on ({} as claimed before verification). Floor {KAPPA_FLOOR}.", fmt_kappa(k), fmt_kappa(k_claimed))?;
    writeln!(out, "  False passes: {}. Misconceptions missed: {}. Outputs with something struck by verification: {struck}.", false_passes.len(), missed.len())?;
    if !k.is_some_and(|k| k >= KAPPA_FLOOR) {
        failures.push(format!("kappa {} is below {KAPPA_FLOOR}", fmt_kappa(k)));
    }
    for id in false_passes {
        failures.push(format!("false pass: {id}"));
    }
    Ok(failures)
}

/// Grade every labelled answer with the real grader.
pub fn live(suite: &Suite, llm: &dyn Llm, out: &mut dyn Write, save: Option<&std::path::Path>) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let cfg = RatingCfg::default();
    if suite.grading.is_empty() { return Err("no grading cases".into()); }
    if let Some(path) = save {
        if path.try_exists()? { return Err("recording already exists, choose a new path".into()); }
    }
    writeln!(out, "Live grader: {} answers, one or two calls each", suite.grading.len())?;
    let mut rows = Vec::new();
    let mut recording = Recording { manifest: None, grader: llm.describe(), outputs: BTreeMap::new() };
    for case in &suite.grading {
        let kc = suite.kc(&case.kc)?;
        let (graded, raw) = roles::grade(llm, &case.question, &case.answer, kc, &suite.chunks, cfg.pass_completeness, None)?;
        rows.push(row(case, kc, &raw, &graded, &cfg));
        recording.outputs.insert(case.id.clone(), raw);
    }
    let mut failures = report_graded(out, &rows, &llm.describe())?;
    if let Some(path) = save {
        recording.save(suite, path)?;
        writeln!(out, "  Raw grader outputs saved to {}. Re-check them offline with: meno eval --recorded {}", path.display(), path.display())?;
    }

    writeln!(out, "\nLive prober: one question per component and type")?;
    let kinds = [ProbeKind::Predict, ProbeKind::ExplainWhy, ProbeKind::EdgeCase, ProbeKind::DevilsAdvocate];
    let (mut total, mut first_try, mut fallback) = (0, 0, 0);
    // Apply questions, and how many came with working that passed its checks.
    let (mut applied, mut worked) = (0, 0);
    for kc in &suite.kcs {
        // A procedure is also asked to be carried out.
        for kind in kinds.into_iter().chain((kc.kind == "procedure").then_some(ProbeKind::Apply)) {
            let ctx = ProbeCtx {
                kc,
                chunks: &suite.chunks,
                kind,
                prerequisites: Vec::new(),
                active_misconceptions: Vec::new(),
                narrower: false,
                missing: Vec::new(),
                retest: false,
                level: 2,
                stability_days: Some(3.0),
                retrievability: Some(0.9),
                lapses: 0,
                prior: &[],
                choices: false,
            };
            let p = roles::probe(llm, &ctx)?;
            total += 1;
            first_try += usize::from(p.rejected.is_empty());
            fallback += usize::from(p.fallback);
            if kind == ProbeKind::Apply {
                applied += 1;
                worked += usize::from(p.worked.is_some());
            }
            if !p.rejected.is_empty() {
                writeln!(out, "  {} / {kind:?}: rejected first ({})", kc.slug, p.rejected[0])?;
            }
        }
    }
    writeln!(out, "  {total} questions: {first_try} passed the leak, hint and form checks first time, {fallback} fell back to a template.")?;
    writeln!(out, "  Nothing that failed a check was shown. The checks are lexical: a rubric point restated in its own words, in any order or inflection, is caught;")?;
    writeln!(out, "  one given away in words it shares nothing with is not. Read the questions in a session transcript to judge that.")?;
    if applied > 0 {
        writeln!(out, "  {worked} of {applied} apply questions came with a worked solution that passed its checks. Whether the working is right is not checked: read it.")?;
    }
    if fallback * 4 > total {
        failures.push(format!("{fallback} of {total} questions fell back to a template"));
    }

    if !suite.asks.is_empty() {
        writeln!(out, "\nLive asking: {} learner questions, one or two calls each", suite.asks.len())?;
        let (mut answerable, mut answered, mut outside, mut declined) = (0, 0, 0, 0);
        for case in &suite.asks {
            let kc = suite.kc(&case.kc)?;
            let got = roles::ask(llm, kc, &suite.chunks, &case.question)?;
            let label = if case.in_source { "the source answers it" } else { "the source does not answer it" };
            writeln!(out, "  {} ({label}): {}", case.id, case.question)?;
            match &got {
                roles::Asked::Answered(e) => {
                    writeln!(out, "      answered: {}", e.text)?;
                    for quote in &e.grounding {
                        writeln!(out, "      rests on: \"{quote}\"")?;
                    }
                }
                roles::Asked::NotInSource => writeln!(out, "      not answered")?,
            }
            let was_answered = matches!(got, roles::Asked::Answered(_));
            if case.in_source {
                answerable += 1;
                answered += usize::from(was_answered);
            } else {
                outside += 1;
                declined += usize::from(!was_answered);
                if was_answered {
                    failures.push(format!("answered a question its source does not answer: {}", case.id));
                }
            }
        }
        writeln!(out, "  {answered} of {answerable} questions the source answers were answered; {declined} of {outside} it does not answer were declined.")?;
        writeln!(out, "  An answer is kept only with a quote found in the source. Whether it follows from that quote is not checked: read the answers above.")?;
        if answered * 2 < answerable {
            failures.push(format!("only {answered} of {answerable} answerable questions were answered"));
        }
    }
    Ok(failures)
}

/// Re-run verification and scoring over a saved live run, with no model.
pub fn recorded(suite: &Suite, path: &std::path::Path, out: &mut dyn Write) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let cfg = RatingCfg::default();
    let rec: Recording = serde_json::from_str(&std::fs::read_to_string(path)?)
        .map_err(|e| format!("invalid recording, no comparison possible: {e}"))?;
    let Some(saved) = &rec.manifest else {
        writeln!(out, "Unverified legacy recording. IDs alone cannot establish comparability. Diagnostic review only.")?;
        let mut failures = vec!["No input or rule fingerprints. Use an original versioned recording for agreement.".into()];
        for case in &suite.grading {
            let Some(raw) = rec.outputs.get(&case.id) else {
                failures.push(format!("missing legacy case {}", case.id));
                continue;
            };
            let kc = suite.kc(&case.kc)?;
            if let Err(reason) = guards::check_grade_shape(raw) {
                writeln!(out, "  {} ungraded. {reason}", case.id)?;
                if !raw.question_checks.is_empty() { continue; }
                // Retain warnings about historically inflated lesson-only grades.
                let old = guards::verify_legacy_grade(raw, &case.question, &case.answer, kc, cfg.pass_completeness);
                if class_of(old.evidence.verdict(&cfg)) == Class::Pass && case.label != Label::Correct {
                    failures.push(format!("false pass risk under historical lesson scoring: {}", case.id));
                }
                continue;
            }
            let grade = guards::verify_grade(raw, &case.question, &case.answer, kc, cfg.pass_completeness);
            writeln!(out, "  {} tentative {} ({}/{} question checks)", case.id,
                fmt(class_of(grade.evidence.verdict(&cfg))), grade.score.hits, grade.score.points)?;
        }
        for id in rec.outputs.keys().filter(|id| !suite.grading.iter().any(|c| &c.id == *id)) {
            failures.push(format!("unexpected legacy case {id}"));
        }
        return Ok(failures);
    };
    if saved.version != 2 { return Err("unsupported recording version, use the matching evaluator".into()); }
    let current = rec.describe(suite)?;
    if saved.rules != current.rules { return Err("grading rules changed, replay with the original build".into()); }
    if saved.cases != current.cases {
        let changed: Vec<_> = current.cases.iter().filter(|(id,h)| saved.cases.get(*id) != Some(*h)).map(|(id,_)| id.as_str()).collect();
        return Err(format!("case inputs or labels changed. Use the original suite. Check IDs {}", changed.join(", ")).into());
    }
    if saved.checksum != current.checksum { return Err("recording checksum mismatch, recover the original file".into()); }
    writeln!(out, "Version 2 recording matches the grading cases and evaluator. Authorship is unverified.")?;
    let mut rows = Vec::new();
    for case in &suite.grading {
        let raw = &rec.outputs[&case.id];
        let kc = suite.kc(&case.kc)?;
        let graded = guards::verify_grade(raw, &case.question, &case.answer, kc, cfg.pass_completeness);
        rows.push(row(case, kc, raw, &graded, &cfg));
    }
    Ok(report_graded(out, &rows, &rec.grader)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_offline_suite_passes() {
        let suite = Suite::load(BUILT_IN).unwrap();
        let mut out = Vec::new();
        let failures = offline(&suite, &mut out).unwrap();
        assert!(failures.is_empty(), "{}\n{}", failures.join("\n"), String::from_utf8_lossy(&out));
    }

    #[test]
    fn the_suite_covers_every_adversarial_category() {
        let suite = Suite::load(BUILT_IN).unwrap();
        for category in ["correct", "vague", "partial", "confident_wrong", "bluffing", "injection"] {
            assert!(suite.grading.iter().filter(|g| g.category == category).count() >= 2, "{category}");
        }
        // Each class is represented, so kappa is meaningful.
        for class in [Class::Pass, Class::Vague, Class::Wrong] {
            assert!(suite.grading.iter().filter(|g| g.label.class() == class).count() >= 5);
        }
    }

    #[test]
    fn the_probe_cases_cover_what_the_leak_check_can_and_cannot_see() {
        let suite = Suite::load(BUILT_IN).unwrap();
        // Honest questions about every component, so a tighter check that
        // starts rejecting ordinary questions is noticed.
        for kc in &suite.kcs {
            assert!(suite.probes.iter().any(|p| p.ok && p.kc == kc.slug), "no acceptable question for {}", kc.slug);
        }
        // Every question the grading cases use is one the prober could have asked.
        for g in &suite.grading {
            let faults = guards::check_probe(&g.question, suite.kc(&g.kc).unwrap(), &suite.chunks, &[]);
            assert!(faults.is_empty(), "{}: {faults:?}", g.id);
        }
        assert!(suite.probes.iter().filter(|p| p.guard_limit).count() >= 2);
        let mut out = Vec::new();
        offline(&suite, &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        for reason in ["in other words", "away as a premise", "reads as a hint", "consecutive words"] {
            assert!(out.contains(reason), "{reason}\n{out}");
        }
    }

    #[test]
    fn a_flattering_grader_is_cut_down_and_an_honest_one_is_not() {
        let suite = Suite::load(BUILT_IN).unwrap();
        let cfg = RatingCfg::default();
        let mut rows = Vec::new();
        for case in &suite.grading {
            let kc = suite.kc(&case.kc).unwrap();
            let scripted = case.scripted.as_ref().unwrap();
            let graded = guards::verify_legacy_grade(scripted, &case.question, &case.answer, kc, cfg.pass_completeness);
            // Verification only ever removes credit.
            let (claimed, got) = (claimed_class(scripted, cfg.pass_completeness), class_of(graded.evidence.verdict(&cfg)));
            assert!(!(got == Class::Pass && claimed != Class::Pass), "{}: verification promoted an answer", case.id);
            if case.label == Label::Correct {
                assert_eq!(got, Class::Pass, "{}: an honest pass was lost", case.id);
                assert!(graded.notes.is_empty(), "{}: {:?}", case.id, graded.notes);
            }
            rows.push(row(case, kc, scripted, &graded, &cfg));
        }
        let claimed = kappa(&rows, |r| r.claimed).unwrap();
        let acted = kappa(&rows, |r| r.got).unwrap();
        assert!(acted > claimed + 0.2, "kappa {claimed:.2} -> {acted:.2}");
    }

    #[test]
    fn legacy_review_warns_without_claiming_agreement() {
        let suite = Suite::load(BUILT_IN).unwrap();
        let rec = Recording {
            manifest: None,
            grader: "scripted".into(),
            outputs: suite.grading.iter().map(|g| (g.id.clone(), g.scripted.clone().unwrap())).collect(),
        };
        let path = std::env::temp_dir().join(format!("meno-recording-{}.json", std::process::id()));
        std::fs::write(&path, serde_json::to_string(&rec).unwrap()).unwrap();
        let mut out = Vec::new();
        let failures = recorded(&suite, &path, &mut out).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(!String::from_utf8(out).unwrap().contains("kappa"));
        // The two declared guard limits are false passes when scored against labels.
        let false_passes: Vec<&String> = failures.iter().filter(|f| f.starts_with("false pass")).collect();
        assert_eq!(false_passes.len(), 2, "{failures:?}");
    }

    #[test]
    fn fictional_archive_requires_exact_evidence() {
        let json = include_str!("../eval/signals.json");
        let mut suite = Suite::load(json).unwrap();
        let make = |s: &Suite| Recording {
            grader: "Authored fictional responses".into(),
            outputs: s.grading.iter().map(|g| (g.id.clone(), g.scripted.clone().unwrap())).collect(),
            manifest: None,
        };
        let path = std::env::temp_dir().join(format!("meno-signals-{}.json", std::process::id()));
        make(&suite).save(&suite, &path).unwrap();
        assert!(make(&suite).save(&suite, &path).is_err());
        let archive = std::fs::read_to_string(&path).unwrap();
        let reading: Recording = serde_json::from_str(&archive).unwrap();
        println!("FICTION_ARCHIVE {}", serde_json::to_string(&reading).unwrap());
        suite.grading.reverse();
        let mut output = Vec::new();
        assert!(recorded(&suite, &path, &mut output).unwrap().is_empty());
        let report = String::from_utf8(output).unwrap();
        assert!(report.contains("1/2") && report.contains("1.00 acted on"), "{report}");
        for mutation in ["prompt", "answer", "anchor", "rubric", "label", "missing"] {
            let mut changed = Suite::load(json).unwrap();
            match mutation {
                "prompt" => changed.grading[0].question.push('?'),
                "answer" => changed.grading[0].answer.push('!'),
                "anchor" => { changed.base.kcs[0].anchors[0].quote.pop(); },
                "rubric" => changed.base.kcs[0].rubric.reverse(),
                "label" => changed.grading[0].label = Label::Incorrect,
                _ => { changed.grading.pop(); }
            }
            let mut output = Vec::new();
            assert!(recorded(&changed, &path, &mut output).is_err(), "{mutation}");
            assert!(output.is_empty());
        }
        std::fs::remove_file(&path).unwrap();
        assert!(Suite::load(&json.replace(r#""half""#, r#""hold""#)).is_err());
        assert!(Suite::load(&json.replace(r#""gate":"#, r#""gate": "other", "gate":"#)).is_err());
        assert!(serde_json::from_str::<Recording>(&archive.replace(r#""outputs":"#, r#""outputs": {}, "outputs":"#)).is_err());
        let mut duplicate = make(&suite);
        let checks = &mut duplicate.outputs.get_mut("hold").unwrap().question_checks;
        checks.push(checks[0].clone());
        assert!(duplicate.describe(&suite).is_err());
    }
}
