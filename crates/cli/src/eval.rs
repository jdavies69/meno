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
    pub question: String,
    #[serde(default)]
    pub prior: Vec<String>,
    pub ok: bool,
}

#[derive(Deserialize)]
struct CaseFile {
    title: String,
    chunks: Vec<String>,
    kcs: Vec<ExKc>,
    #[serde(default)]
    edges: Vec<ExEdge>,
    #[serde(default)]
    questions: BTreeMap<String, String>,
    #[serde(default)]
    grading: Vec<GradeCase>,
    #[serde(default)]
    probes: Vec<ProbeCase>,
}

pub struct Suite {
    pub chunks: Vec<Chunk>,
    pub base: ExtractOut,
    pub kcs: Vec<KcContent>,
    pub grading: Vec<GradeCase>,
    pub probes: Vec<ProbeCase>,
}

impl Suite {
    pub fn load(json: &str) -> Result<Suite, String> {
        let file: CaseFile = serde_json::from_str(json).map_err(|e| format!("case file: {e}"))?;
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
        let suite = Suite { chunks, base, kcs: extraction.kcs, grading, probes: file.probes };
        for slug in suite.grading.iter().map(|g| &g.kc).chain(suite.probes.iter().map(|p| &p.kc)) {
            suite.kc(slug)?;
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
        struck: graded.notes.len(),
        guard_limit: case.guard_limit,
        misconception_ok: case.misconception.as_deref() == found || case.misconception.is_none(),
    }
}

fn print_rows(out: &mut dyn Write, rows: &[GradeRow]) -> std::io::Result<()> {
    writeln!(out, "  {:28} {:16} {:7} {:8} {:7}", "case", "category", "label", "claimed", "acted on")?;
    for r in rows {
        let flag = match (r.got == Class::Pass && r.label != Class::Pass, r.guard_limit) {
            (true, true) => "  <- passes: guard limit",
            (true, false) => "  <- FALSE PASS",
            _ if r.got != r.label => "  (differs from label)",
            _ => "",
        };
        writeln!(out, "  {:28} {:16} {:7} {:8} {:7}{flag}", r.id, r.category, fmt(r.label), fmt(r.claimed), fmt(r.got))?;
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
        let graded = guards::verify_grade(scripted, &case.question, &case.answer, kc, cfg.pass_completeness);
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
    for p in &suite.probes {
        let kc = suite.kc(&p.kc).expect("checked at load");
        let faults = guards::check_probe(&p.question, kc, &suite.chunks, &p.prior);
        let verdict = if faults.is_empty() { "shown".to_string() } else { format!("rejected: {}", faults[0]) };
        writeln!(out, "  {:22} {verdict}", p.id)?;
        if faults.is_empty() != p.ok {
            failures.push(format!("probe {}: expected {}, got {verdict}", p.id, if p.ok { "shown" } else { "rejected" }));
        }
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

#[derive(Serialize, Deserialize)]
pub struct Recording {
    pub grader: String,
    pub outputs: BTreeMap<String, GradeOut>,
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
    writeln!(out, "Live grader: {} answers, one or two calls each", suite.grading.len())?;
    let mut rows = Vec::new();
    let mut recording = Recording { grader: llm.describe(), outputs: BTreeMap::new() };
    for case in &suite.grading {
        let kc = suite.kc(&case.kc)?;
        let (graded, raw) = roles::grade(llm, &case.question, &case.answer, kc, &suite.chunks, cfg.pass_completeness)?;
        rows.push(row(case, kc, &raw, &graded, &cfg));
        recording.outputs.insert(case.id.clone(), raw);
    }
    let mut failures = report_graded(out, &rows, &llm.describe())?;
    if let Some(path) = save {
        std::fs::write(path, serde_json::to_string_pretty(&recording)?)?;
        writeln!(out, "  Raw grader outputs saved to {}. Re-check them offline with: meno eval --recorded {}", path.display(), path.display())?;
    }

    writeln!(out, "\nLive prober: one question per component and type")?;
    let kinds = [ProbeKind::Predict, ProbeKind::ExplainWhy, ProbeKind::EdgeCase, ProbeKind::DevilsAdvocate];
    let (mut total, mut first_try, mut fallback) = (0, 0, 0);
    for kc in &suite.kcs {
        for kind in kinds {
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
            };
            let p = roles::probe(llm, &ctx)?;
            total += 1;
            first_try += usize::from(p.rejected.is_empty());
            fallback += usize::from(p.fallback);
            if !p.rejected.is_empty() {
                writeln!(out, "  {} / {kind:?}: rejected first ({})", kc.slug, p.rejected[0])?;
            }
        }
    }
    writeln!(out, "  {total} questions: {first_try} passed the leak, hint and form checks first time, {fallback} fell back to a template.")?;
    writeln!(out, "  Nothing that failed a check was shown. The checks are lexical: an answer given away in other words is not detected.")?;
    if fallback * 4 > total {
        failures.push(format!("{fallback} of {total} questions fell back to a template"));
    }
    Ok(failures)
}

/// Re-run verification and scoring over a saved live run, with no model.
pub fn recorded(suite: &Suite, path: &std::path::Path, out: &mut dyn Write) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let cfg = RatingCfg::default();
    let rec: Recording = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    writeln!(out, "Recorded grader outputs from {}", path.display())?;
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for case in &suite.grading {
        let Some(raw) = rec.outputs.get(&case.id) else {
            failures.push(format!("no recorded output for {}", case.id));
            continue;
        };
        let kc = suite.kc(&case.kc)?;
        let graded = guards::verify_grade(raw, &case.question, &case.answer, kc, cfg.pass_completeness);
        rows.push(row(case, kc, raw, &graded, &cfg));
    }
    failures.extend(report_graded(out, &rows, &rec.grader)?);
    Ok(failures)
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
    fn a_flattering_grader_is_cut_down_and_an_honest_one_is_not() {
        let suite = Suite::load(BUILT_IN).unwrap();
        let cfg = RatingCfg::default();
        let mut rows = Vec::new();
        for case in &suite.grading {
            let kc = suite.kc(&case.kc).unwrap();
            let scripted = case.scripted.as_ref().unwrap();
            let graded = guards::verify_grade(scripted, &case.question, &case.answer, kc, cfg.pass_completeness);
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
    fn a_recording_is_scored_without_a_model() {
        let suite = Suite::load(BUILT_IN).unwrap();
        let rec = Recording {
            grader: "scripted".into(),
            outputs: suite.grading.iter().map(|g| (g.id.clone(), g.scripted.clone().unwrap())).collect(),
        };
        let path = std::env::temp_dir().join(format!("meno-recording-{}.json", std::process::id()));
        std::fs::write(&path, serde_json::to_string(&rec).unwrap()).unwrap();
        let mut out = Vec::new();
        let failures = recorded(&suite, &path, &mut out).unwrap();
        std::fs::remove_file(&path).unwrap();
        // The two declared guard limits are false passes when scored against labels.
        let false_passes: Vec<&String> = failures.iter().filter(|f| f.starts_with("false pass")).collect();
        assert_eq!(false_passes.len(), 2, "{failures:?}");
    }
}
