//! elenchus: a local learning engine. See DESIGN.md.

mod eval;
mod guards;
mod ingest;
mod llm;
mod roles;
mod session;
mod store;

use elenchus_core::metrics::calibration;
use elenchus_core::{Event, EventKind, Purpose, ReviewRecord, Ts, fit};
use std::io::Write;
use std::path::PathBuf;
use store::{CourseContent, Store};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "\
elenchus: spaced repetition with Socratic questions, from any source

  elenchus learn <url | file | \"a topic in a sentence\">   build a course
  elenchus study [--max N]                                  answer what is due
  elenchus status                                           skill map
  elenchus courses                                          list courses
  elenchus calibrate                                        log loss and RMSE (bins) of predicted recall
  elenchus optimise                                         fit FSRS parameters to your own reviews
  elenchus replay                                           verify state is reproducible from the event log
  elenchus eval [--live [--save FILE] | --recorded FILE] [--cases FILE]
                                                            guard suite; grader agreement with labels

Options: --course N (default: the newest), --db PATH (default: $ELENCHUS_DB or ~/.local/share/elenchus/elenchus.db)
Model:   ANTHROPIC_API_KEY, or ELENCHUS_PROVIDER=openai with OPENAI_API_KEY, OPENAI_BASE_URL and ELENCHUS_MODEL.
         ELENCHUS_MODEL overrides the default model.";

fn now() -> Ts {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as Ts)
}

struct Args {
    positional: Vec<String>,
    flags: std::collections::BTreeMap<String, Option<String>>,
}

impl Args {
    const WITH_VALUE: [&'static str; 6] = ["--db", "--course", "--max", "--save", "--recorded", "--cases"];
    const BARE: [&'static str; 1] = ["--live"];

    fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut args = Args { positional: Vec::new(), flags: Default::default() };
        let mut raw = raw.peekable();
        while let Some(a) = raw.next() {
            if Self::WITH_VALUE.contains(&a.as_str()) {
                let v = raw.next().ok_or_else(|| format!("{a} needs a value"))?;
                args.flags.insert(a, Some(v));
            } else if Self::BARE.contains(&a.as_str()) {
                args.flags.insert(a, None);
            } else if a.starts_with("--") {
                return Err(format!("unknown option {a}"));
            } else {
                args.positional.push(a);
            }
        }
        Ok(args)
    }

    fn value(&self, flag: &str) -> Option<&str> {
        self.flags.get(flag).and_then(|v| v.as_deref())
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.contains_key(flag)
    }

    fn number<T: std::str::FromStr>(&self, flag: &str) -> Result<Option<T>, String> {
        self.value(flag).map(|v| v.parse().map_err(|_| format!("{flag} expects a number, got '{v}'"))).transpose()
    }
}

fn db_path(args: &Args) -> PathBuf {
    if let Some(p) = args.value("--db") {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("ELENCHUS_DB").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("elenchus").join("elenchus.db")
}

fn open_course(store: &Store, args: &Args) -> Res<store::Course> {
    let id = match args.number::<i64>("--course")? {
        Some(id) => id,
        None => store.latest_course()?.ok_or("there are no courses yet. Build one with: elenchus learn <url | file | topic>")?,
    };
    store.load_course(id)
}

fn learn(store: &mut Store, arg: &str) -> Res<()> {
    let llm = llm::from_env()?;
    let (title_hint, text, origin, provenance) = match ingest::Source::detect(arg) {
        ingest::Source::Url(url) => {
            println!("Fetching {url}");
            let (title, text) = ingest::fetch(&url)?;
            (title, text, url, "source")
        }
        ingest::Source::File(path) => {
            let text = std::fs::read_to_string(&path)?;
            (String::new(), text, path, "source")
        }
        ingest::Source::Topic(topic) => {
            println!("No source given, so {} will write one. It will be stored and marked as model-written:", llm.describe());
            println!("questions are graded against that text, and it is only as reliable as the model.");
            let p = roles::primer(llm.as_ref(), &topic)?;
            (p.title, p.text, topic, "model_generated")
        }
    };
    let text = ingest::clean(&text);
    ingest::check_size(&text)?;
    let chunks = ingest::chunk(&text);
    println!("{} characters in {} chunks. Extracting knowledge components with {} (this can take a few minutes)", text.chars().count(), chunks.len(), llm.describe());
    let x = roles::extract(llm.as_ref(), &chunks)?;
    let title = [x.title.as_str(), title_hint.as_str(), "Untitled course"].into_iter().find(|t| !t.trim().is_empty()).unwrap().to_string();
    let content = CourseContent { title, origin, provenance: provenance.to_string(), chunks, kcs: x.kcs, edges: x.edges };
    let id = store.create_course(&content, &Default::default(), &[], now())?;

    let count = |kind: &str| content.kcs.iter().filter(|k| k.kind == kind).count();
    println!("\nCourse {id}: {}", content.title);
    println!(
        "  {} components ({} facts, {} procedures, {} mental models), {} prerequisite links, {} misconceptions to watch for.",
        content.kcs.len(),
        count("fact"),
        count("procedure"),
        count("mental_model"),
        content.edges.len(),
        content.kcs.iter().map(|k| k.misconceptions.len()).sum::<usize>()
    );
    println!("  Every component and rubric point was found word for word in the source.");
    println!("Start with: elenchus study");
    Ok(())
}

fn study(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let llm = llm::from_env()?;
    let limit = args.number::<usize>("--max")?;
    let wait = |ms: i64| std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
    let mut session = session::Session::open(store, &course, llm.as_ref(), Box::new(now), Box::new(wait))?;
    println!("{} — {} components. Model: {}", course.content.title, course.content.kcs.len(), llm.describe());
    if course.content.provenance == "model_generated" {
        println!("Note: this course's source text was written by a model, not supplied by you.");
    }
    println!("Answer in your own words. \"idk\" if you don't know. :map for progress, :q to stop, :help for more.");
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    session.run(&mut stdin.lock(), &mut out, limit)?;
    let s = &session.summary;
    println!("\n{} questions, {} episodes closed.", s.questions, s.episodes);
    if s.fallback_probes + s.rejected_probes + s.overclaims > 0 {
        println!(
            "Checks: {} questions had a model draft rejected ({} fell back to a template); {} grades claimed more than their quotes supported and were cut down.",
            s.rejected_probes, s.fallback_probes, s.overclaims
        );
    }
    Ok(())
}

fn status(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let (engine, state, records) = session::replay(store, &course)?;
    println!("Course {}: {} ({}, {})", course.id, course.content.title, course.content.origin, course.content.provenance);
    session::map(&engine, &state, &course, now(), &mut std::io::stdout())?;
    println!("{} episodes in the log.", records.len());
    Ok(())
}

/// Reviews the memory model made a prediction for.
fn predictions(records: &[ReviewRecord]) -> Vec<(f64, bool)> {
    records.iter().filter(|r| r.purpose != Purpose::Placement).filter_map(|r| r.predicted_r.map(|p| (p, r.recalled))).collect()
}

/// Reviews that changed a memory state, which is what FSRS is fitted to.
fn fsrs_history(records: &[ReviewRecord]) -> Vec<ReviewRecord> {
    records.iter().filter(|r| r.purpose != Purpose::Placement || r.recalled).cloned().collect()
}

fn calibrate(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let (_, state, records) = session::replay(store, &course)?;
    let pairs = predictions(&records);
    println!("Course {}: {} episodes in the log, {} with a prediction to score.", course.id, records.len(), pairs.len());
    let Some(c) = calibration(&pairs, 10) else {
        println!("Nothing to score yet: a prediction exists only from the second review of a component onward.");
        return Ok(());
    };
    println!("\nThe engine's predictions (both memory hypotheses, blended by trust), scored at the moment each question was asked:");
    println!("  predicted recall {:.3}, observed {:.3}", c.mean_predicted, c.observed);
    println!("  log loss    {:.4}   (always predicting the observed rate would score {:.4})", c.log_loss, c.baseline_log_loss);
    println!("  RMSE (bins) {:.4}", c.rmse_bins);
    println!("  predicted      n   mean predicted   observed");
    for b in c.bins.iter().filter(|b| b.n > 0) {
        println!("  {:.1} - {:.1}  {:5}            {:.3}      {:.3}", b.lo, b.hi, b.n, b.mean_predicted, b.observed);
    }
    if c.n < 200 {
        println!("  With {} predictions these figures are rough; they settle at a few hundred.", c.n);
    }
    let (items, _) = fit::training_items(&fsrs_history(&records));
    if !items.is_empty() {
        let e = fit::evaluate(state.model.params(), &items)?;
        println!("\nFSRS's own evaluation of the current parameters over the explicit review history ({} items):", items.len());
        println!("  log loss {:.4}, RMSE (bins) {:.4}", e.log_loss, e.rmse_bins);
    }
    Ok(())
}

fn optimise(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let (engine, mut state, records) = session::replay(store, &course)?;
    let (items, ids) = fit::training_items(&fsrs_history(&records));
    if items.len() < 400 {
        println!("{} review items so far. Fitting needs about 400 to beat the defaults reliably; nothing was changed.", items.len());
        return Ok(());
    }
    let before = fit::evaluate(state.model.params(), &items)?;
    let params = fit::optimise(items.clone(), ids)?;
    let after = fit::evaluate(&params, &items)?;
    println!("log loss {:.4} -> {:.4}, RMSE (bins) {:.4} -> {:.4} (on the reviews used for fitting)", before.log_loss, after.log_loss, before.rmse_bins, after.rmse_bins);
    if after.log_loss >= before.log_loss {
        println!("The fitted parameters are no better; nothing was changed.");
        return Ok(());
    }
    let ev = Event { ts: now(), kind: EventKind::ParamsSet { params } };
    engine.apply(&mut state, &ev)?;
    store.append(course.id, &ev)?;
    println!("Parameters recorded in the event log. They apply to every review from here on.");
    Ok(())
}

fn replay(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let v = session::verify(store, &course)?;
    println!("Course {}: {} events replayed twice to identical state; {} reviews match the cache row for row.", course.id, v.events, v.reviews);
    Ok(())
}

fn run_eval(args: &Args) -> Res<bool> {
    let json = match args.value("--cases") {
        Some(path) => std::fs::read_to_string(path)?,
        None => eval::BUILT_IN.to_string(),
    };
    let suite = eval::Suite::load(&json)?;
    let mut out = std::io::stdout();
    let mut failures = eval::offline(&suite, &mut out)?;
    writeln!(out)?;
    if let Some(path) = args.value("--recorded") {
        failures.extend(eval::recorded(&suite, std::path::Path::new(path), &mut out)?);
    } else if args.has("--live") {
        let llm = llm::from_env()?;
        failures.extend(eval::live(&suite, llm.as_ref(), &mut out, args.value("--save").map(std::path::Path::new))?);
    } else {
        writeln!(out, "Grader agreement (Cohen's kappa against the labels) needs a model: elenchus eval --live --save run.json")?;
        writeln!(out, "That makes about {} grader calls and {} prober calls.", suite.grading.len(), suite.kcs.len() * 4)?;
    }
    if failures.is_empty() {
        writeln!(out, "\nPASS")?;
    } else {
        writeln!(out, "\nFAIL")?;
        for f in &failures {
            writeln!(out, "  {f}")?;
        }
    }
    Ok(failures.is_empty())
}

fn run() -> Res<bool> {
    let args = Args::parse(std::env::args().skip(1))?;
    let Some(command) = args.positional.first().map(String::as_str) else {
        println!("{USAGE}");
        return Ok(true);
    };
    if command == "eval" {
        return run_eval(&args);
    }
    if matches!(command, "help" | "-h") {
        println!("{USAGE}");
        return Ok(true);
    }
    let mut store = Store::open(&db_path(&args))?;
    match command {
        "learn" => {
            let what = args.positional.get(1..).filter(|r| !r.is_empty()).ok_or("learn needs a URL, a file, or a topic")?.join(" ");
            learn(&mut store, &what)?;
        }
        "study" => study(&store, &args)?,
        "status" => status(&store, &args)?,
        "courses" => {
            let courses = store.courses()?;
            if courses.is_empty() {
                println!("No courses yet. Build one with: elenchus learn <url | file | topic>");
            }
            for (id, title, origin) in courses {
                println!("{id:4}  {title}  ({origin})");
            }
        }
        "calibrate" => calibrate(&store, &args)?,
        "optimise" | "optimize" => optimise(&store, &args)?,
        "replay" => replay(&store, &args)?,
        other => return Err(format!("unknown command '{other}'\n\n{USAGE}").into()),
    }
    Ok(true)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("elenchus: {e}");
            std::process::exit(2);
        }
    }
}
