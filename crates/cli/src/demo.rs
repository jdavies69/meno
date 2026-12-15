//! A local sample that uses the regular session loop with fixed questions and answers.

use crate::session::Session;
use meno_core::{EngineCfg, Ts};
use meno_engine::Res;
use meno_engine::llm::{Llm, LlmError, Request, Role};
use meno_engine::store::{Anchor, Chunk, CourseContent, KcContent, RubricPoint, Store};
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{BufRead, Write};

const SOURCE: &str = "When you need enough supplies and can buy only whole packages, round up to the next whole package. Rounding down leaves you short.";

struct SampleTutor(Cell<usize>);

impl Llm for SampleTutor {
    fn complete(&self, req: &Request) -> Result<Value, LlmError> {
        match req.role {
            Role::Prober => {
                let questions = [
                    "A recipe needs 2.3 bags of flour. The store sells sealed bags. What rounding instruction would you give the shopper?",
                    "A painter estimates a job will take 4.2 cans, and the shop sells only full cans. What rounding instruction would you give the painter?",
                ];
                let index = self.0.get();
                self.0.set(index + 1);
                Ok(json!({ "question": questions[index % questions.len()] }))
            }
            Role::Grader => {
                let answer = req
                    .user
                    .split_once("\n<answer>\n")
                    .and_then(|(_, text)| text.strip_suffix("\n</answer>\n"))
                    .ok_or_else(|| LlmError::BadJson("sample answer is missing".into()))?;
                let words = answer
                    .trim_end_matches(['.', '!', '?'])
                    .to_ascii_lowercase();
                let correct = matches!(
                    words.as_str(),
                    "round up" | "round it up" | "round upward" | "round upwards"
                );
                let hits = if correct {
                    json!([{ "point": 0, "learner_quote": answer }])
                } else {
                    json!([])
                };
                Ok(json!({
                    "rubric_hits": hits,
                    "contradiction": "",
                    "misconception_hit": null,
                    "correctness": if correct { "correct" } else { "incorrect" },
                    "reasoning_depth": u8::from(correct),
                    "answer_completeness": u8::from(correct),
                    "needs_narrower_probe": false,
                }))
            }
            _ => Err(LlmError::Config(
                "the offline sample only asks and grades questions".into(),
            )),
        }
    }

    fn describe(&self) -> String {
        "offline sample".into()
    }
}

pub fn run(input: &mut dyn BufRead, out: &mut dyn Write) -> Res<()> {
    let content = CourseContent {
        title: "Buying enough supplies".into(),
        origin: "Built-in sample".into(),
        provenance: "source".into(),
        chunks: vec![Chunk {
            start: 0,
            end: SOURCE.len(),
            text: SOURCE.into(),
        }],
        kcs: vec![KcContent {
            slug: "estimating-whole-packages".into(),
            statement: "Round up when buying enough whole packages.".into(),
            kind: "procedure".into(),
            rubric: vec![RubricPoint {
                point: "Round up to the next whole package.".into(),
                chunk: 0,
                quote: "round up to the next whole package".into(),
            }],
            misconceptions: vec![],
            anchors: vec![Anchor {
                chunk: 0,
                start: 0,
                end: SOURCE.len(),
            }],
            area: String::new(),
        }],
        edges: vec![],
    };
    let mut store = Store::in_memory()?;
    let mut cfg = EngineCfg::default();
    cfg.diag.enabled = false;
    let id = store.create_course(&content, &cfg, &[], 0)?;
    let course = store.load_course(id)?;
    let tutor = SampleTutor(Cell::new(0));
    let elapsed = Cell::<Ts>::new(0);
    let clock = || meno_engine::now() + elapsed.get();
    let pause = |ms| elapsed.set(elapsed.get() + ms);
    let mut session = Session::open(&store, &course, &tutor, Box::new(clock), Box::new(pause))?;

    writeln!(out, "Meno demo · {}", content.title)?;
    writeln!(
        out,
        "This sample runs offline and uses short, fixed answers. Your demo progress is temporary."
    )?;
    writeln!(
        out,
        "Answer with a short phrase beginning with ‘round’. Type idk to see the source, :map for progress, or :q to quit."
    )?;
    session.run(input, out, Some(2))?;
    writeln!(
        out,
        "\nTo study your own material, set up a model and run `meno start \"how rainbows form\"`."
    )?;
    writeln!(out, "Run `meno --help` for model settings.")?;
    Ok(())
}
