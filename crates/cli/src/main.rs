//! meno: a local learning engine. See DESIGN.md.

mod demo;
mod eval;
mod session;

use meno_engine::controller::{Controller, Cx};
use meno_engine::course::{self, Progress};
use meno_engine::reports::{self, Optimised};
use meno_engine::store::{self, Store};
use meno_engine::{Res, ingest, llm, now, record};
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "\
Meno turns articles, notes, and topics into questions and schedules reviews.

Get started
  meno demo                                             try a sample offline, with no API key
  meno start <url | file | \"topic\"> [--max N]          build a course and start studying
  meno study [--max N]                                  continue with what is due

More commands
  meno learn <url | file | \"topic\">                    build a course for later
  meno status                                           skill map
  meno known                                            what you understand, across every course
  meno courses [--archived]                             list courses
  meno add <id> <url | file | what else to cover>        add material or a direction to a course
  meno areas                                            the parts of a course, and where you stand in each
  meno aside <id> <area | component>...                  stop studying part of a course; what you learned is kept
  meno back <id> <area | component>...                   take it up again
  meno rename <id> <new name>                           give a course another name
  meno archive <id> | meno restore <id>                 put a course away, or bring it back
  meno delete <id> --yes                                remove a course and its whole history, for good
  meno calibrate                                        log loss and RMSE (bins) of predicted recall
  meno optimise                                         fit FSRS parameters to your own reviews
  meno replay                                           verify state is reproducible from the event log
  meno eval [--live [--save FILE] | --recorded FILE] [--cases FILE]
                                                        guard suite; grader agreement with labels

Options: --course N (default: the newest), --db PATH (default: $MENO_DB or ~/.local/share/meno/meno.db)
Model:   Set ANTHROPIC_API_KEY, or set MENO_PROVIDER=openai, OPENAI_API_KEY and MENO_MODEL.
         For an OpenAI-compatible server, set OPENAI_BASE_URL to its API base URL.
         MENO_MODEL can also override the default Anthropic model.";

struct Args {
    positional: Vec<String>,
    flags: std::collections::BTreeMap<String, Option<String>>,
}

impl Args {
    const WITH_VALUE: [&'static str; 6] = ["--db", "--course", "--max", "--save", "--recorded", "--cases"];
    const BARE: [&'static str; 5] = ["--live", "--help", "-h", "--archived", "--yes"];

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
    args.value("--db").map_or_else(meno_engine::default_db_path, PathBuf::from)
}

fn open_course(store: &Store, args: &Args) -> Res<store::Course> {
    let id = match args.number::<i64>("--course")? {
        Some(id) => id,
        None => store.latest_course()?.ok_or("no courses yet. Try `meno demo` or create one with `meno start \"how rainbows form\"`.")?,
    };
    store.load_course(id)
}

/// Add a source, or a direction in the learner's words, to a course.
fn add(store: &mut Store, llm: &dyn llm::Llm, id: i64, arg: &str) -> Res<()> {
    let base = store.load_course(id)?.content;
    let grown = course::extend_unless(llm, &base, &ingest::Source::detect(arg), &mut |p| report(p, true), &|| false)?;
    course::save_extension(store, id, &base, &grown, now())?;
    println!(
        "Added {} components to course {id} ({}), which now has {}. What you had studied is as you left it.",
        grown.kcs.len() - base.kcs.len(),
        grown.title,
        grown.kcs.len()
    );
    if grown.provenance != course::SOURCE {
        println!("Note: some or all of this course's source text was written by a model, not supplied by you.");
    }
    Ok(())
}

/// The parts of a course and where the learner stands in each. Components
/// that have no area are sorted into areas first, if a model can be reached.
fn areas(store: &mut Store, args: &Args) -> Res<()> {
    let mut course = open_course(store, args)?;
    if course.content.kcs.iter().any(|k| k.area.is_empty()) {
        match llm::from_env() {
            Ok(llm) => {
                println!("Sorting the course into areas with {}", llm.describe());
                if let Some(sorted) = course::sort_into_areas(llm.as_ref(), &course.content)? {
                    store.set_areas(course.id, &sorted)?;
                    course = store.load_course(course.id)?;
                }
            }
            Err(e) => println!("Some of this course has not been sorted into areas, which needs a model ({e})."),
        }
    }
    let (engine, state, _) = meno_engine::controller::replay(store, &course)?;
    let mut names: Vec<&str> = Vec::new();
    for kc in &course.content.kcs {
        if !names.contains(&kc.area.as_str()) {
            names.push(&kc.area);
        }
    }
    println!("Course {}: {}", course.id, course.content.title);
    let width = names.iter().map(|n| n.len()).max().unwrap_or(0).max("(not sorted)".len());
    for name in names {
        let of_area = || (0..state.kcs.len()).filter(|&k| course.content.kcs[k].area == name);
        let planned = of_area().filter(|&k| !state.kcs[k].aside).count();
        let learned = of_area().filter(|&k| !state.kcs[k].aside && state.kcs[k].level >= engine.cfg.mastery_level).count();
        let aside = of_area().count() - planned;
        let shown = if name.is_empty() { "(not sorted)" } else { name };
        let note = if aside > 0 { format!(", {aside} set aside") } else { String::new() };
        println!("  {shown:width$}  {learned} of {planned} at level {} or above{note}", engine.cfg.mastery_level);
    }
    Ok(())
}

/// Set parts of a course aside, or bring them back. Each name is an area or
/// the slug of one component.
fn plan(store: &Store, id: i64, names: &[String], aside: bool) -> Res<()> {
    let course = store.load_course(id)?;
    let mut ctl = Controller::open(store, &course)?;
    let mut out: Vec<usize> = (0..ctl.state.kcs.len()).filter(|&k| ctl.state.kcs[k].aside).collect();
    for name in names {
        let wanted = name.trim().to_lowercase();
        let kcs = &course.content.kcs;
        let mut named: Vec<usize> = (0..kcs.len()).filter(|&k| !kcs[k].area.is_empty() && kcs[k].area.to_lowercase() == wanted).collect();
        if named.is_empty() {
            named = (0..kcs.len()).filter(|&k| kcs[k].slug == wanted).collect();
        }
        if named.is_empty() {
            return Err(format!("course {id} has no area or component called \"{name}\". `meno areas --course {id}` and `meno status --course {id}` list them.").into());
        }
        out.retain(|k| !named.contains(k));
        if aside {
            out.extend(named);
        }
    }
    // Changing the plan asks no model anything.
    let offline = meno_engine::offline::OfflineTutor::new();
    let mut clock = now;
    ctl.replan(&mut Cx { store, course: &course, llm: &offline, clock: &mut clock }, &out)?;
    let left = ctl.state.kcs.iter().filter(|k| !k.aside).count();
    println!("Course {id} ({}): {left} components in the plan, {} set aside. What you learned about them is kept.", course.content.title, ctl.state.kcs.len() - left);
    Ok(())
}

fn report(p: Progress, adding: bool) {
    match p {
        Progress::Fetching { url } => println!("Fetching {url}"),
        Progress::Reading { .. } | Progress::Verified { .. } => {}
        Progress::WritingSource { model } if adding => {
            println!("This says what to cover without teaching it, so {model} will write the text. It will be stored and marked as model-written.");
        }
        Progress::WritingSource { model } => {
            println!("No source given, so {model} will write one. It will be stored and marked as model-written:");
            println!("questions are graded against that text, and it is only as reliable as the model.");
        }
        Progress::Chunked { chars, chunks } => println!("{chars} characters in {chunks} chunks."),
        Progress::Extracting { part: 1, attempt: 1, parts, model, .. } => {
            println!("Extracting knowledge components with {model} (this can take a few minutes)");
            if parts > 1 {
                println!("  The source is long, so it is read in {parts} parts.\n  Part 1 of {parts}");
            }
        }
        Progress::Extracting { part, parts, attempt: 1, .. } => println!("  Part {part} of {parts}"),
        Progress::Extracting { attempt, of, rejected, .. } => println!("  Attempt {attempt} of {of}: the last one had {rejected} faults against the source."),
    }
}

fn learn(store: &mut Store, llm: &dyn llm::Llm, arg: &str) -> Res<i64> {
    let content = course::build(llm, &ingest::Source::detect(arg), &mut |p| report(p, false))?;
    let id = course::save(store, &content, now())?;
    let carried = record::carry_into(store, llm, id, now())?;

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
    if carried > 0 {
        println!("  {carried} of them match something you already understand in another course. Placement starts from that, and still checks.");
    }
    Ok(id)
}

fn study(store: &Store, course: &store::Course, llm: &dyn llm::Llm, limit: Option<usize>) -> Res<()> {
    let wait = |ms: i64| std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
    let mut session = session::Session::open(store, course, llm, Box::new(now), Box::new(wait))?;
    println!("{} — {} components. Model: {}", course.content.title, course.content.kcs.len(), llm.describe());
    if course.content.provenance != course::SOURCE {
        println!("Note: some or all of this course's source text was written by a model, not supplied by you.");
    }
    println!("Answer in your own words, or type idk to pass. Use :map for progress, :q to stop, or :help for more.");
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    session.run(&mut stdin.lock(), &mut out, limit)?;
    let s = &session.ctl.summary;
    println!("\n{} questions, {} episodes closed.", s.questions, s.episodes);
    if s.fallback_probes + s.rejected_probes + s.overclaims > 0 {
        println!(
            "Checks: {} questions had a model draft rejected ({} fell back to a template); {} grades claimed more than their quotes supported and were cut down.",
            s.rejected_probes, s.fallback_probes, s.overclaims
        );
    }
    Ok(())
}

/// Everything understood, across every course.
fn known(store: &Store) -> Res<()> {
    let record = record::understood(store, now())?;
    if record.is_empty() {
        println!("Nothing yet. A concept is listed once you have been tested on it directly and can do it independently.");
        return Ok(());
    }
    let mut course = None;
    let mut by_course = record.clone();
    by_course.sort_by_key(|u| u.course);
    for u in &by_course {
        if course != Some(u.course) {
            course = Some(u.course);
            println!("\n{}{}", u.course_title, if u.archived { " (archived)" } else { "" });
        }
        let recall = u.recall.map_or(String::new(), |r| format!(", recall {:.0}%", r * 100.0));
        println!("  {} (level {}{recall})\n    {}", u.slug, u.level, u.statement);
    }
    println!("\n{} concepts understood. A new course is matched against these, so placement starts from what you know.", record.len());
    Ok(())
}

fn status(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let (engine, state, records) = meno_engine::controller::replay(store, &course)?;
    println!("Course {}: {} ({}, {})", course.id, course.content.title, course.content.origin, course.content.provenance);
    session::map(&engine, &state, &course, now(), &mut std::io::stdout())?;
    println!("{} episodes in the log.", records.len());
    Ok(())
}

fn calibrate(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let report = reports::calibrate(store, &course)?;
    println!("Course {}: {} episodes in the log, {} with a prediction to score.", course.id, report.episodes, report.scored);
    let Some(c) = report.calibration else {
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
    if let Some((items, e)) = report.fsrs {
        println!("\nFSRS's own evaluation of the current parameters over the explicit review history ({items} items):");
        println!("  log loss {:.4}, RMSE (bins) {:.4}", e.log_loss, e.rmse_bins);
    }
    Ok(())
}

fn optimise(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    match reports::optimise(store, &course, now())? {
        Optimised::TooFew { items } => {
            println!("{items} review items so far. Fitting needs about {} to beat the defaults reliably; nothing was changed.", reports::MIN_FIT_ITEMS);
        }
        Optimised::NoBetter { before, after, .. } => {
            println!("log loss {:.4} -> {:.4}, RMSE (bins) {:.4} -> {:.4} (on the reviews used for fitting)", before.log_loss, after.log_loss, before.rmse_bins, after.rmse_bins);
            println!("The fitted parameters are no better; nothing was changed.");
        }
        Optimised::Applied { before, after, .. } => {
            println!("log loss {:.4} -> {:.4}, RMSE (bins) {:.4} -> {:.4} (on the reviews used for fitting)", before.log_loss, after.log_loss, before.rmse_bins, after.rmse_bins);
            println!("Parameters recorded in the event log. They apply to every review from here on.");
        }
    }
    Ok(())
}

fn replay(store: &Store, args: &Args) -> Res<()> {
    let course = open_course(store, args)?;
    let v = reports::verify(store, &course)?;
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
    if args.has("--save") && !args.has("--live") || args.has("--recorded") && args.has("--live") {
        return Err("choose either offline replay with --recorded or live evaluation with optional --save".into());
    }
    let mut failures = if let Some(path) = args.value("--recorded") {
        eval::recorded(&suite, std::path::Path::new(path), &mut out)?
    } else {
        eval::offline(&suite, &mut out)?
    };
    if args.has("--live") {
        let llm = llm::from_env()?;
        failures.extend(eval::live(&suite, llm.as_ref(), &mut out, args.value("--save").map(std::path::Path::new))?);
    } else if !args.has("--recorded") {
        writeln!(out, "Grader agreement (Cohen's kappa against the labels) needs a model: meno eval --live --save run.json")?;
        writeln!(out, "That makes about {} grader calls, {} prober calls and {} for learner questions.", suite.grading.len(), suite.kcs.len() * 4 + suite.kcs.iter().filter(|k| k.kind == "procedure").count(), suite.asks.len())?;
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
    let command = args.positional.first().map_or("help", String::as_str);
    if command == "help" || args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Ok(true);
    }
    let path = db_path(&args);
    match command {
        "eval" => return run_eval(&args),
        "demo" => demo::run(&mut std::io::stdin().lock(), &mut std::io::stdout().lock())?,
        "learn" | "start" => {
            let what = args.positional[1..].join(" ");
            if what.trim().is_empty() {
                return Err(format!("{command} needs a URL, a text file, or a topic. Try `meno {command} \"how rainbows form\"`.").into());
            }
            if command == "start" && args.has("--course") {
                return Err(format!("{command} creates a new course. To open an existing one, use `meno study --course ID`.").into());
            }
            let limit = if command == "start" { args.number::<usize>("--max")? } else { None };
            let llm = llm::from_env()?;
            let mut store = Store::open(&path)?;
            let id = learn(&mut store, llm.as_ref(), &what)?;
            if args.has("--db") {
                println!("Continue with `meno study --course {id}` and the same `--db` option.");
            } else {
                println!("Continue with `meno study --course {id}`.");
            }
            if command == "start" {
                study(&store, &store.load_course(id)?, llm.as_ref(), limit)?;
            }
        }
        "study" => {
            let limit = args.number::<usize>("--max")?;
            let store = Store::open(&path)?;
            let course = open_course(&store, &args)?;
            study(&store, &course, llm::from_env()?.as_ref(), limit)?;
        }
        "status" => status(&Store::open(&path)?, &args)?,
        "known" => known(&Store::open(&path)?)?,
        "courses" => {
            let store = Store::open(&path)?;
            let archived = args.has("--archived");
            let courses = if archived { store.archived_courses()? } else { store.courses()? };
            if courses.is_empty() && archived {
                println!("No archived courses.");
            } else if courses.is_empty() {
                println!("No courses yet. Try `meno demo` or create one with `meno start \"how rainbows form\"`.");
            }
            for (id, title, origin) in courses {
                println!("{id:4}  {title}  ({origin})");
            }
            if !archived {
                let away = store.archived_courses()?.len();
                if away > 0 {
                    println!("{away} archived. List them with `meno courses --archived`.");
                }
            }
        }
        "add" => {
            let id: i64 = args.positional.get(1).and_then(|v| v.parse().ok()).ok_or("add needs a course id. `meno courses` lists them.")?;
            let what = args.positional.get(2..).unwrap_or_default().join(" ");
            if what.trim().is_empty() {
                return Err("add needs a URL, a file, or what else the course should cover. Try `meno add 1 \"more on financing\"`.".into());
            }
            let llm = llm::from_env()?;
            let mut store = Store::open(&path)?;
            add(&mut store, llm.as_ref(), id, &what)?;
        }
        "areas" => areas(&mut Store::open(&path)?, &args)?,
        "aside" | "back" => {
            let id: i64 = args.positional.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| format!("{command} needs a course id. `meno courses` lists them."))?;
            let names = args.positional.get(2..).unwrap_or_default();
            if names.is_empty() {
                return Err(format!("{command} needs an area or a component. `meno areas --course {id}` lists the areas.").into());
            }
            plan(&Store::open(&path)?, id, names, command == "aside")?;
        }
        "rename" | "archive" | "restore" | "delete" => {
            let id: i64 = args.positional.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| format!("{command} needs a course id. `meno courses` lists them."))?;
            let mut store = Store::open(&path)?;
            let title = store.load_course(id)?.content.title;
            match command {
                "rename" => {
                    let name = args.positional[2..].join(" ");
                    store.rename_course(id, &name)?;
                    println!("Course {id} is now \"{}\" (was \"{title}\").", store.load_course(id)?.content.title);
                }
                "archive" => {
                    store.set_archived(id, true, now())?;
                    println!("Archived course {id}: {title}. Its history is kept; bring it back with `meno restore {id}`.");
                }
                "restore" => {
                    store.set_archived(id, false, now())?;
                    println!("Restored course {id}: {title}.");
                }
                _ if !args.has("--yes") => {
                    let events = store.events(id)?.len();
                    return Err(format!(
                        "this would remove course {id} (\"{title}\") and its {events} recorded events for good. \
                         Run `meno delete {id} --yes` to do it, or `meno archive {id}` to hide it and keep the history."
                    )
                    .into());
                }
                _ => {
                    store.delete_course(id)?;
                    println!("Deleted course {id}: {title}.");
                }
            }
        }
        "calibrate" => calibrate(&Store::open(&path)?, &args)?,
        "optimise" | "optimize" => optimise(&Store::open(&path)?, &args)?,
        "replay" => replay(&Store::open(&path)?, &args)?,
        other => return Err(format!("unknown command '{other}'\n\n{USAGE}").into()),
    }
    Ok(true)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("meno: {e}");
            std::process::exit(2);
        }
    }
}
