
use crate::{ingest, offline::OfflineTutor, roles};
use meno_core::{
    ProbeKind,
    evidence::{RatingCfg, Verdict},
};
use serde_json::json;

#[test]
fn acceptance() {
    // Source, question, valid wording, insufficient evidence, contradiction.
    let cases = [
        (
            "Water boils when its vapour pressure equals the pressure of the air around it.",
            "When does water boil?",
            "When vapor pressure matches atmospheric pressure.",
            "Water pressure.",
            "Its vapour pressure does not equal the surrounding air pressure.",
        ),
        (
            "Food therefore takes longer to cook at altitude, because the water never gets as hot.",
            "Why does food take longer to cook at altitude?",
            "The water boils at a lower temperature.",
            "It takes longer.",
            "The water gets hotter.",
        ),
        (
            "Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast.",
            "What happens to air pressure as you climb?",
            "It drops.",
            "Air pressure.",
            "It rises.",
        ),
        (
            "A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.",
            "How does a pressure cooker change the pressure inside the pot?",
            "It goes up",
            "The pot",
            "It falls",
        ),
        (
            "The blue tank holds 2.5 litres.",
            "How much does the blue tank hold?",
            "2.5 L",
            "2.5 kg",
            "25 litres",
        ),
        (
            "The crate weighs 7 kg.",
            "How much does the crate weigh?",
            "Seven kilograms",
            "7",
            "-7 kg",
        ),
        (
            "Dr. Núñez uses a glass prism.",
            "What does Dr. Núñez use?",
            "A GLASS prism",
            "Glass",
            "Not a glass prism",
        ),
        (
            "NASA stands for National Aeronautics and Space Administration.",
            "What does NASA stand for?",
            "national aeronautics and space administration",
            "National Administration",
            "Not National Aeronautics and Space Administration",
        ),
        (
            "The solar oven does not require fuel.",
            "What does the solar oven not require?",
            "Fuel",
            "Solar oven",
            "The solar oven requires fuel.",
        ),
        (
            "The bridge closed because the river flooded.",
            "Why did the bridge close?",
            "Because the river flooded.",
            "The bridge.",
            "The river did not flood.",
        ),
        (
            "The hiker’s bottle holds 3 litres!",
            "How much does the hiker’s bottle hold?",
            "three liters",
            "litres",
            "4 litres",
        ),
        (
            "The orange sensor measures 8 metres.",
            "What does the orange sensor measure?",
            "8 m",
            "8 minutes",
            "9 metres",
        ),
        (
            "The alarm rings when the gate opens.",
            "When does the alarm ring?",
            "When the gate opens.",
            "Gate.",
            "The gate does not open.",
        ),
        (
            "The U.S. lab uses a copper coil.",
            "What does the U.S. lab use?",
            "Copper coil",
            "Coil",
            "No copper coil",
        ),
        (
            "The drum HOLDS 5 liters.",
            "How much does the drum hold?",
            "Five litres",
            "5 kg",
            "6 L",
        ),
        (
            "The red rescue boat holds six people.",
            "How many people does the red rescue boat hold?",
            "6",
            "People",
            "Not six people",
        ),
        (
            "Inés Rivera designed the cedar footbridge.",
            "Who designed the cedar footbridge?",
            "INÉS RIVERA",
            "Rivera",
            "Not Inés Rivera",
        ),
        (
            "The sample jar holds 2.50 litres.",
            "How much does the sample jar hold?",
            "2.5 L",
            "2.5",
            "3.5 litres",
        ),
        (
            "A seed stores chemical energy.",
            "What does a seed store?",
            "Chemical energy",
            "Seed",
            "No chemical energy",
        ),
    ];
    for (text, q, yes, near, no) in cases {
        let chunks = ingest::chunk(text);
        let tutor = OfflineTutor;
        let course = roles::extract(&tutor, &chunks).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let kc = &course.kcs[0];
        let ctx = roles::ProbeCtx {
            kc,
            chunks: &chunks,
            kind: ProbeKind::Predict,
            prerequisites: vec!["Other facts.", "Unrelated."],
            active_misconceptions: vec![],
            narrower: false,
            missing: vec![],
            retest: false,
            level: 0,
            stability_days: None,
            retrievability: None,
            lapses: 0,
            prior: &[],
            choices: false,
        };
        let asked = roles::probe(&tutor, &ctx).unwrap();
        assert_eq!(asked.question, q);
        let mut reversed = ctx;
        reversed.prerequisites.reverse();
        assert_eq!(roles::probe(&tutor, &reversed).unwrap().question, q);
        assert!(roles::grade(&tutor, "Different question?", yes, kc, &chunks, 0.7, None).is_err());
        let grade = |answer| {
            roles::grade(&tutor, q, answer, kc, &chunks, 0.7, None)
                .map(|(g, _)| g.evidence.verdict(&RatingCfg::default()))
                .ok()
        };
        assert_eq!(grade(yes), Some(Verdict::Pass), "{q}: {yes}");
        assert_eq!(grade(near), None, "{q}: {near}");
        assert_eq!(grade(no), Some(Verdict::Wrong), "{q}: {no}");
        assert_ne!(grade(q), Some(Verdict::Pass));
        let recheck = roles::regrade(&tutor, q, yes, kc, &chunks, 0.7, None, &[], Some(no)).unwrap();
        assert_eq!(recheck.0.evidence.verdict(&RatingCfg::default()), Verdict::Pass);
        println!(
            "LEDGER {}",
            json!({"source":text,"title":super::super::note_title(kc),"slug":kc.slug,"question":q,"pass":yes,"unscored":near,"wrong":no})
        );
    }
    for text in [
        "The tank holds 2 litres. The tank holds 3 litres.",
        "The lamp requires it.",
        "The sample was perhaps contaminated.",
        "The clock uses 20 mW.",
        "It contains three litres of clean water.",
        "They are red and yellow.",
        "The tank holds holds four litres.",
        "Heat.",
        "光合作用。",
        "Does the tank hold four litres?",
        "The blue box contains the blue box.",
        "The road closed because it broke.",
        "The table might contain six drawers.",
    ] {
        assert!(roles::extract(&OfflineTutor, &ingest::chunk(text)).is_err(), "{text}");
        println!("LEDGER {}", json!({"source":text,"withheld":true}));
    }
}

#[test]
fn older_identifiers_and_distinct_labels_survive_reordering() {
    let facts = [
        "Water boils when its vapour pressure equals the pressure of the air around it.",
        "Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast.",
        "Food therefore takes longer to cook at altitude, because the water never gets as hot.",
        "A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.",
    ];
    let mut shuffled = facts;
    shuffled.reverse();
    let read = |src: &str| roles::extract(&OfflineTutor, &ingest::chunk(src)).unwrap();
    let first = read(&facts.join(" "));
    assert_eq!(
        first.kcs.iter().map(|kc| kc.slug.as_str()).collect::<Vec<_>>(),
        [
            "water-boils-vapour",
            "pressure-falls-climb",
            "food-therefore-takes",
            "pressure-cooker-raises"
        ]
    );
    assert_eq!(first.edges.len(), 3);
    let second = read(&shuffled.join(" "));
    for (a, b) in first.kcs.iter().zip(second.kcs.iter().rev()) {
        assert_eq!(a.slug, b.slug);
        assert_eq!(super::super::note_title(a), super::super::note_title(b));
        let mut connected = a.clone();
        connected.slug = "human-authored".into();
        assert!(super::super::note_title(&connected).is_none());
    }
    // Existing import threshold remains separate from the sentence grammar.
    assert!(ingest::check_size("The jar holds two litres.").is_err());
}
