use meno_engine::{
    guards,
    llm::LlmError,
    offline::{
        OfflineTutor,
        cards::{self, Card},
    },
    roles,
};
fn card(q: &str, a: &str) -> Card {
    Card {
        question: q.into(),
        answer: a.into(),
        excerpt: "Blanket thickness — 2.5 mm".into(),
    }
}

#[test]
fn structured_evidence_and_ambiguous_items() {
    let rows = cards::suggest(
        "Q: Which tool spreads ink?\nA: A brayer\nDeckle edge: The rough edge of handmade paper\nIt is light.\nQ: How thick is the blanket?\nA: 2.5 mm\nQ: How thick is the blanket?\nA: 2.5 cm\nQ: Which tool spreads ink?\nA: A brayer\nQ: Which colour fades?\n",
    );
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0].excerpt, "Q: Which tool spreads ink?\nA: A brayer");
    assert_eq!(rows[1].question, "What does “Deckle edge” mean?");
    let issues = cards::issues(&rows);
    assert!(issues[0].is_empty() && issues[1].is_empty() && !issues[2].is_empty());
    assert!(issues[3].starts_with("Conflict") && issues[4].starts_with("Conflict"));
    assert!(issues[5].starts_with("Duplicate") && !issues[6].is_empty());
    assert!(cards::build(rows, "test".into()).is_err());
}
#[test]
fn reject_leaks_and_uncertain_keys() {
    for (q, a) in [
        ("Which tool is a brayer?", "A brayer"),
        ("Which part measures 2.5 millimetres?", "2.5 mm"),
        ("What is it called?", "Burin"),
        ("Which colour dries first?", "Blue or red"),
        ("How wide is the plate?", "24 cm / 42 cm"),
        ("Which tool spreads ink?", "Not sure"),
        ("Which tool spreads ink?", "?"),
        ("How thick is the blanket?", "skip"),
    ] {
        assert!(
            cards::build(vec![card(q, a)], "test".into()).is_err(),
            "{q} {a}"
        );
    }
    assert_eq!(
        cards::suggest(&"It is light.\n".repeat(1500)).len(),
        cards::LIMIT + 1
    );
}
#[test]
fn only_exact_keys_earn_credit() {
    for (q, a, others) in [
        (
            "How thick is the blanket?",
            "2.5 mm",
            vec![
                "2.5 cm",
                "25 mm",
                "0.25 cm",
                "-2.5 mm",
                "2.5 MM",
                "2.5 mm or 4 mm",
                "2.5",
                "not 2.5 mm",
            ],
        ),
        (
            "Which tool spreads the ink?",
            "Brayer",
            vec!["Brush", "Brayer or brush"],
        ),
        (
            "Which tool spreads ink?",
            "A brayer",
            vec![
                "A palette knife",
                "An ink roller",
                "Never a brayer",
                "A brayer and a squeegee",
            ],
        ),
        (
            "What does “Deckle edge” mean?",
            "The rough edge of handmade paper",
            vec![
                "A rough border on handmade paper",
                "The smooth edge of handmade paper",
            ],
        ),
    ] {
        let content = cards::build(vec![card(q, a)], "test".into()).unwrap();
        let kc = &content.kcs[0];
        assert_eq!(kc.statement, q);
        assert!(!kc.slug.contains(a));
        assert!(
            content.chunks[0]
                .text
                .contains("Original note\nBlanket thickness")
        );
        assert!(content.chunks[0].text.ends_with(a));
        let (grade, raw) = roles::grade(&OfflineTutor, q, a, kc, &content.chunks, 1.0, None).unwrap();
        assert_eq!(grade.score.hits, 1);
        assert_eq!(grade.hits, vec![0]);
        let mut forged = raw.clone();
        forged.rubric_hits[0].learner_quote = "Wrong".into();
        assert!(
            guards::verify_grade(&forged, q, "Wrong", kc, 1.0)
                .hits
                .is_empty()
        );
        assert!(!guards::verify_grade(&raw, q, a, kc, 1.0).overclaimed);
        for other in others {
            assert!(
                matches!(
                    roles::grade(&OfflineTutor, q, other, kc, &content.chunks, 1.0, None),
                    Err(LlmError::Unscored(_))
                ),
                "{other}"
            );
        }
        assert!(
            roles::grade(
                &OfflineTutor,
                "Different question?",
                a,
                kc,
                &content.chunks,
                1.0,
                None
            )
            .is_err()
        );
    }
}
