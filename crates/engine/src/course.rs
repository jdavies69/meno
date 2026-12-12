//! Building a course: source in, grounded content out. Nothing here touches
//! the database until the content has passed every check, so the long model
//! calls can run without holding it.

use crate::Res;
use crate::ingest::{self, Source};
use crate::llm::Llm;
use crate::roles;
use crate::store::{CourseContent, Store};
use meno_core::Ts;

pub const SOURCE: &str = "source";
pub const MODEL_GENERATED: &str = "model_generated";
/// Part the learner's own source and part written by the model.
pub const MIXED: &str = "mixed";

/// What is happening, for whoever is watching a course being built.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Fetching { url: String },
    Reading { path: String },
    /// No source was given, so the model is writing one.
    WritingSource { model: String },
    Chunked { chars: usize, chunks: usize },
    /// Attempt `attempt` of `of` at part `part` of `parts`; a source short
    /// enough to read in one call has one part. `rejected` is how many faults
    /// the previous attempt was turned down for.
    Extracting { part: usize, parts: usize, attempt: usize, of: usize, rejected: usize, model: String },
    /// Every quote was found in the source.
    Verified { components: usize, links: usize },
}

/// The build was called off. Nothing was stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The course was cancelled before it was finished. Nothing was saved.")
    }
}

impl std::error::Error for Cancelled {}

/// Turn a source into course content that has passed every grounding check.
pub fn build(llm: &dyn Llm, source: &Source, progress: &mut dyn FnMut(Progress)) -> Res<CourseContent> {
    build_unless(llm, source, progress, &|| false)
}

/// As [`build`], giving up with [`Cancelled`] once `cancelled` says so. It is
/// asked between steps: a request already with the model runs to its end, and
/// its answer is dropped.
pub fn build_unless(llm: &dyn Llm, source: &Source, progress: &mut dyn FnMut(Progress), cancelled: &dyn Fn() -> bool) -> Res<CourseContent> {
    let stop = || if cancelled() { Err(Box::new(Cancelled) as Box<dyn std::error::Error>) } else { Ok(()) };
    stop()?;
    let (title_hint, text, origin, provenance) = read(llm, source, progress)?;
    stop()?;
    let text = ingest::clean(&text);
    ingest::check_size(&text)?;
    let chunks = ingest::chunk(&text);
    progress(Progress::Chunked { chars: text.chars().count(), chunks: chunks.len() });
    let model = llm.describe();
    let x = roles::extract_with(llm, &chunks, &mut |a| {
        if cancelled() {
            return false;
        }
        progress(Progress::Extracting { part: a.part, parts: a.parts, attempt: a.attempt, of: roles::extract_attempts(), rejected: a.rejected, model: model.clone() });
        true
    })
    .map_err(called_off)?;
    // The last call may have been in flight when the build was called off.
    stop()?;
    progress(Progress::Verified { components: x.kcs.len(), links: x.edges.len() });
    let title = [x.title.as_str(), title_hint.as_str(), "Untitled course"].into_iter().find(|t| !t.trim().is_empty()).unwrap().trim().to_string();
    Ok(CourseContent { title, origin, provenance: provenance.to_string(), chunks, kcs: x.kcs, edges: x.edges })
}

fn called_off(e: roles::ExtractError) -> Box<dyn std::error::Error> {
    match e {
        roles::ExtractError::Cancelled => Box::new(Cancelled),
        other => Box::new(other),
    }
}

/// The source's text, with a title to fall back on, where it came from and
/// whose words it is.
fn read(llm: &dyn Llm, source: &Source, progress: &mut dyn FnMut(Progress)) -> Res<(String, String, String, &'static str)> {
    Ok(match source {
        Source::Url(url) => {
            progress(Progress::Fetching { url: url.clone() });
            let (title, text) = ingest::fetch(url)?;
            (title, text, url.clone(), SOURCE)
        }
        Source::File(path) => {
            progress(Progress::Reading { path: path.clone() });
            let bytes = std::fs::read(path).map_err(|e| format!("could not read {path}: {e}"))?;
            let text = if ingest::is_pdf(&bytes) {
                ingest::pdf_text(&bytes).map_err(|e| format!("{path}: {e}"))?
            } else {
                String::from_utf8(bytes).map_err(|_| format!("{path} is not plain text. Meno reads UTF-8 text, Markdown and PDF files."))?
            };
            let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().replace(['-', '_'], " ")).unwrap_or_default();
            (stem, text, path.clone(), SOURCE)
        }
        Source::Text { title, origin, text } => {
            (title.clone().unwrap_or_default(), text.clone(), origin.clone(), SOURCE)
        }
        Source::Topic(topic) => {
            progress(Progress::WritingSource { model: llm.describe() });
            let p = roles::primer(llm, topic)?;
            (p.title, p.text, topic.clone(), MODEL_GENERATED)
        }
    })
}

/// Nothing in what was given could be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NothingToAdd;

impl std::fmt::Display for NothingToAdd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Nothing new to learn was found in that, so the course is as it was.")
    }
}

impl std::error::Error for NothingToAdd {}

/// Add to a course that exists. `base` comes back with more chunks and more
/// components after the ones it had, which keep their places, so the learner's
/// history still means what it meant.
///
/// What is added depends on what was given:
/// - material that teaches (notes, an article, a chapter) is read like any
///   source, and its components are tied to its own sentences;
/// - a direction in the learner's words ("more on financing"), given as
///   [`Source::Topic`], has the model write source text for what is missing;
/// - an outline of what the course should cover, such as an exam's content
///   list, teaches nothing itself, so it is used the same way as a direction.
pub fn extend_unless(llm: &dyn Llm, base: &CourseContent, source: &Source, progress: &mut dyn FnMut(Progress), cancelled: &dyn Fn() -> bool) -> Res<CourseContent> {
    let stop = || if cancelled() { Err(Box::new(Cancelled) as Box<dyn std::error::Error>) } else { Ok(()) };
    stop()?;
    let model = llm.describe();
    let (mut text, mut written) = match source {
        Source::Topic(direction) => {
            progress(Progress::WritingSource { model: model.clone() });
            (roles::addendum(llm, &base.title, &base.kcs, direction, "")?.text, true)
        }
        given => {
            let text = read(llm, given, progress)?.1;
            if text.split_whitespace().count() < ingest::MIN_SOURCE_WORDS {
                // Too short to be a source: a line or two saying what is wanted.
                progress(Progress::WritingSource { model: model.clone() });
                (roles::addendum(llm, &base.title, &base.kcs, &text, "")?.text, true)
            } else {
                (text, false)
            }
        }
    };
    loop {
        stop()?;
        let clean = ingest::clean(&text);
        ingest::check_size(&clean)?;
        let offset = base.chunks.last().map_or(0, |c| c.end);
        let mut chunks = base.chunks.clone();
        chunks.extend(ingest::chunk(&clean).into_iter().map(|c| crate::store::Chunk { start: c.start + offset, end: c.end + offset, text: c.text }));
        progress(Progress::Chunked { chars: clean.chars().count(), chunks: chunks.len() - base.chunks.len() });
        let x = roles::extract_onto(llm, &chunks, base.chunks.len(), &base.kcs, &base.edges, &mut |a| {
            if cancelled() {
                return false;
            }
            progress(Progress::Extracting { part: a.part, parts: a.parts, attempt: a.attempt, of: roles::extract_attempts(), rejected: a.rejected, model: model.clone() });
            true
        })
        .map_err(called_off)?;
        stop()?;
        match x {
            Some(x) => {
                progress(Progress::Verified { components: x.kcs.len() - base.kcs.len(), links: x.edges.len() - base.edges.len() });
                let provenance = match (base.provenance.as_str(), written) {
                    (MODEL_GENERATED, true) => MODEL_GENERATED,
                    (SOURCE, false) => SOURCE,
                    _ => MIXED,
                };
                return Ok(CourseContent { title: base.title.clone(), origin: base.origin.clone(), provenance: provenance.to_string(), chunks, kcs: x.kcs, edges: x.edges });
            }
            // An outline: it says what to cover and teaches none of it.
            None if !written => {
                progress(Progress::WritingSource { model: model.clone() });
                text = roles::addendum(llm, &base.title, &base.kcs, "", &clean)?.text;
                written = true;
            }
            None => return Err(Box::new(NothingToAdd)),
        }
    }
}

/// Store what [`extend_unless`] added to course `id`, which had `base`.
pub fn save_extension(store: &mut Store, id: i64, base: &CourseContent, grown: &CourseContent, now: Ts) -> Res<meno_core::Event> {
    store.extend_course(id, grown, base.chunks.len(), base.kcs.len(), now)
}

/// An area for every component of `content`, when some have none: the model
/// sorts those into the areas the course has, or into new ones. `None` when
/// every component already has an area, in which case the model is not asked.
pub fn sort_into_areas(llm: &dyn Llm, content: &CourseContent) -> Res<Option<Vec<String>>> {
    if content.kcs.iter().all(|kc| !kc.area.is_empty()) {
        return Ok(None);
    }
    Ok(Some(roles::areas(llm, &content.title, &content.kcs)?))
}

/// Store a built course with the default engine configuration.
pub fn save(store: &mut Store, content: &CourseContent, now: Ts) -> Res<i64> {
    store.create_course(content, &Default::default(), &[], now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offline::OfflineTutor;

    #[test]
    fn a_file_becomes_a_grounded_course_and_progress_is_reported_in_order() {
        let dir = std::env::temp_dir().join(format!("meno-course-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("boiling-water.md");
        let text = "Water boils when its vapour pressure equals the pressure of the air around it. \
                    Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. \
                    Food therefore takes longer to cook at altitude, because the water never gets as hot. \
                    A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.";
        std::fs::write(&path, text).unwrap();

        let mut seen = Vec::new();
        let content = build(&OfflineTutor::new(), &Source::File(path.to_string_lossy().into()), &mut |p| seen.push(p)).unwrap();
        assert_eq!((content.provenance.as_str(), content.kcs.len()), (SOURCE, 4));
        assert_eq!(content.title, "boiling water", "the offline model gives no title, so the file's name stands in");
        // Every anchor is the source's own bytes.
        for kc in &content.kcs {
            assert!(kc.spans(&content.chunks).iter().all(|s| text.contains(s)) && !kc.anchors.is_empty());
        }
        assert!(matches!(seen[0], Progress::Reading { .. }));
        assert!(matches!(seen[1], Progress::Chunked { chunks: 1, .. }));
        assert!(matches!(seen[2], Progress::Extracting { part: 1, parts: 1, attempt: 1, of: 3, rejected: 0, .. }));
        assert_eq!(seen[3], Progress::Verified { components: 4, links: 3 });

        let mut store = Store::in_memory().unwrap();
        let id = save(&mut store, &content, 7).unwrap();
        assert_eq!(store.load_course(id).unwrap().content, content);

        // Something that is not text is refused with a reason, not a decoding error.
        let binary = dir.join("photo.jpg");
        std::fs::write(&binary, [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0xfe]).unwrap();
        let err = build(&OfflineTutor::new(), &Source::File(binary.to_string_lossy().into()), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("not plain text"), "{err}");
        // The offline model cannot write a source, and says so.
        let err = build(&OfflineTutor::new(), &Source::Topic("how rainbows form".into()), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("offline"), "{err}");

        // Direct text (pasted notes or extracted document text) is grounded as a user source.
        let direct = build(
            &OfflineTutor::new(),
            &Source::Text { title: Some("Boiling notes".into()), origin: "Pasted notes".into(), text: text.into() },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!((direct.provenance.as_str(), direct.origin.as_str(), direct.title.as_str(), direct.kcs.len()), (SOURCE, "Pasted notes", "Boiling notes", 4));

        // A PDF on disk is read for its text, and one with none says why.
        let pdf = dir.join("boiling.pdf");
        let lines: Vec<String> = text.split(". ").map(|l| format!("{}.", l.trim_end_matches('.'))).collect();
        std::fs::write(&pdf, ingest::tests::tiny_pdf(&lines.iter().map(String::as_str).collect::<Vec<_>>())).unwrap();
        let from_pdf = build(&OfflineTutor::new(), &Source::File(pdf.to_string_lossy().into()), &mut |_| {}).unwrap();
        assert_eq!((from_pdf.kcs.len(), from_pdf.title.as_str()), (4, "boiling"));
        std::fs::write(&pdf, ingest::tests::tiny_pdf(&[])).unwrap();
        let err = build(&OfflineTutor::new(), &Source::File(pdf.to_string_lossy().into()), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("scan"), "{err}");

        // A build that is called off stops at the next step and stores nothing.
        let calls = std::cell::Cell::new(0);
        let err = build_unless(&OfflineTutor::new(), &Source::File(path.to_string_lossy().into()), &mut |_| {}, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 2
        })
        .unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some(), "{err}");
        assert!(matches!(Source::detect(text), Source::Text { .. }));
        assert!(matches!(Source::detect("how rainbows form"), Source::Topic(_)));
        assert!(matches!(Source::detect("https://example.com/article"), Source::Url(_)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
