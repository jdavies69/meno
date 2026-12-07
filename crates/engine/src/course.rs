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

/// What is happening, for whoever is watching a course being built.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Fetching { url: String },
    Reading { path: String },
    /// No source was given, so the model is writing one.
    WritingSource { model: String },
    Chunked { chars: usize, chunks: usize },
    /// Attempt `attempt` of `of`. `rejected` is how many faults the previous
    /// attempt was turned down for.
    Extracting { attempt: usize, of: usize, rejected: usize, model: String },
    /// Every quote was found in the source.
    Verified { components: usize, links: usize },
}

/// Turn a source into course content that has passed every grounding check.
pub fn build(llm: &dyn Llm, source: &Source, progress: &mut dyn FnMut(Progress)) -> Res<CourseContent> {
    let (title_hint, text, origin, provenance) = match source {
        Source::Url(url) => {
            progress(Progress::Fetching { url: url.clone() });
            let (title, text) = ingest::fetch(url)?;
            (title, text, url.clone(), SOURCE)
        }
        Source::File(path) => {
            progress(Progress::Reading { path: path.clone() });
            let bytes = std::fs::read(path).map_err(|e| format!("could not read {path}: {e}"))?;
            let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not plain text. Meno reads UTF-8 text and Markdown files."))?;
            let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().replace(['-', '_'], " ")).unwrap_or_default();
            (stem, text, path.clone(), SOURCE)
        }
        Source::Topic(topic) => {
            progress(Progress::WritingSource { model: llm.describe() });
            let p = roles::primer(llm, topic)?;
            (p.title, p.text, topic.clone(), MODEL_GENERATED)
        }
    };
    let text = ingest::clean(&text);
    ingest::check_size(&text)?;
    let chunks = ingest::chunk(&text);
    progress(Progress::Chunked { chars: text.chars().count(), chunks: chunks.len() });
    let model = llm.describe();
    let x = roles::extract_with(llm, &chunks, &mut |attempt, rejected| {
        progress(Progress::Extracting { attempt, of: roles::extract_attempts(), rejected, model: model.clone() });
    })?;
    progress(Progress::Verified { components: x.kcs.len(), links: x.edges.len() });
    let title = [x.title.as_str(), title_hint.as_str(), "Untitled course"].into_iter().find(|t| !t.trim().is_empty()).unwrap().trim().to_string();
    Ok(CourseContent { title, origin, provenance: provenance.to_string(), chunks, kcs: x.kcs, edges: x.edges })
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
        assert!(matches!(seen[2], Progress::Extracting { attempt: 1, of: 3, rejected: 0, .. }));
        assert_eq!(seen[3], Progress::Verified { components: 4, links: 3 });

        let mut store = Store::in_memory().unwrap();
        let id = save(&mut store, &content, 7).unwrap();
        assert_eq!(store.load_course(id).unwrap().content, content);

        // Something that is not text is refused with a reason, not a decoding error.
        let binary = dir.join("scan.pdf");
        std::fs::write(&binary, [0x25, 0x50, 0x44, 0x46, 0xff, 0xfe, 0x00]).unwrap();
        let err = build(&OfflineTutor::new(), &Source::File(binary.to_string_lossy().into()), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("not plain text"), "{err}");
        // The offline model cannot write a source, and says so.
        let err = build(&OfflineTutor::new(), &Source::Topic("how rainbows form".into()), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("offline"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
