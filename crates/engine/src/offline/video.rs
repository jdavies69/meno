//! Handwritten worked examples for the built-in course. They take the same
//! path through source verification and diagram validation as model output.

use super::SAMPLE_KCS;
use crate::llm::LlmError;
use crate::llm::schema::{VideoOut, VideoScene, Visual, VisualItem};
use crate::video::{Brief, Mode};
use serde_json::Value;

pub(super) fn plan(prompt: &str) -> Result<Value, LlmError> {
    let brief: Brief = serde_json::from_str(prompt).map_err(|e| LlmError::BadJson(e.to_string()))?;
    let mut scenes = Vec::new();
    let mut check = None;
    for excerpt in &brief.passages {
        let Some(k) = SAMPLE_KCS.iter().find(|k| k.statement == excerpt.idea && excerpt.passage.contains(k.anchor)) else {
            return Err(LlmError::Config("Offline videos are available for the built-in Raft course. Choose a model in Settings to use your own material.".into()));
        };
        let (parts, question, answer) = example(k.slug, excerpt.id);
        check.get_or_insert((question, answer));
        let count = match brief.mode {
            Mode::Concept => 3,
            Mode::Review => 2,
            Mode::Overview if brief.passages.len() > 1 => 1,
            Mode::Overview => 3,
        };
        scenes.extend(parts.into_iter().take(count));
    }
    let (question, answer) = check.ok_or_else(|| LlmError::Config("No Raft examples were selected.".into()))?;
    let title = match brief.mode {
        Mode::Concept => scenes[0].title.clone(),
        Mode::Overview => "How Raft keeps servers in agreement".into(),
        Mode::Review => "Reviewing Raft consensus".into(),
    };
    serde_json::to_value(VideoOut { title, scenes, question: question.into(), answer: answer.into() })
        .map_err(|e| LlmError::BadJson(e.to_string()))
}

fn example(slug: &str, source: u32) -> ([VideoScene; 3], &'static str, &'static str) {
    use Visual::*;
    let scene = |title: &str, visual: Visual, items: &[(&str, &str, f64)], narration: &str| {
        VideoScene {
            title: title.into(), visual, source, narration: narration.into(),
            items: items.iter().map(|&(label, detail, value)| VisualItem { label: label.into(), detail: detail.into(), value }).collect(),
        }
    };
    match slug {
        "quorum-intersection" => ([
            scene("Can both sides choose a leader?", Split, &[
                ("Three servers", "Enough votes to elect a leader", 3.0),
                ("Two servers", "One vote short of a majority", 2.0),
            ], "Imagine five servers keeping copies of the same log. A network failure splits them into groups of three and two. Each group can talk internally. Can each choose a leader? A candidate needs a majority of the original five. Only the larger group can supply those three votes."),
            scene("Find the voter in common", Compare, &[
                ("First candidate", "Votes from A, B and C", 0.0),
                ("Second candidate", "Would need C, D and E", 0.0),
            ], "Now reconnect the servers. Suppose the first candidate gets votes from A, B and C. The second would like votes from C, D and E. Look at C. That server already spent its vote for this term, so the second candidate falls short."),
            scene("Why the rule works for any cluster", Flow, &[
                ("More than half", "Required for each winner", 0.0),
                ("Shared voter", "Two majorities must overlap", 0.0),
                ("One vote", "The shared voter cannot back both", 0.0),
            ], "Try choosing two groups, each bigger than half the cluster, without using a server twice. You always run out of servers. Any two winning groups would have to share a voter. One vote per server per term rules out that second win."),
        ], "Seven servers split into groups of four and three. Could the smaller group elect a leader with unanimous support?",
            "No. Three votes are fewer than the four needed for a majority of all seven, even if everyone in that group agrees."),
        "term-numbers" => ([
            scene("How an old leader discovers it is behind", Flow, &[
                ("Term 4", "The leader loses contact", 0.0),
                ("Term 6", "A message arrives with a higher term", 0.0),
                ("Follower", "The old leader updates and steps down", 0.0),
            ], "Suppose a leader loses contact with the cluster during term four. Other servers reach term six. Once a message stamped six arrives, the old leader has proof that its view is stale. It adopts term six and immediately becomes a follower."),
            scene("A counter is enough", Compare, &[
                ("Wall clock", "How much time has passed?", 0.0),
                ("Term number", "Which election period is newer?", 0.0),
            ], "A term gives elections an order. It tells a server that six comes after four, even if that server missed everything that happened in term five. Nobody needs to agree on exactly how many seconds the disconnection lasted."),
            scene("Read the stamp before acting", Steps, &[
                ("Read", "Find the sender’s term on the message", 0.0),
                ("Compare", "Check it against the local term", 0.0),
                ("Adopt", "Move forward on a larger number", 0.0),
            ], "This also works for a candidate in the middle of an election. Every message carries a term. Read it, compare it with the local number, then move forward if it is larger. A candidate that moves forward must drop out of its old election."),
        ], "A candidate in term eight receives a message from term ten. What changes immediately?",
            "It adopts term ten and becomes a follower. The larger number shows that its election is already out of date."),
        "split-vote-prevention" => ([
            scene("Election timeouts in milliseconds", Bars, &[
                ("Server A", "Times out first in this example", 160.0),
                ("Server B", "Still waiting", 215.0),
                ("Server C", "Still waiting", 270.0),
            ], "What if two servers ask for votes at exactly the same moment? The vote could split. Each server picks a random timeout. In this example the waits are one hundred sixty, two hundred fifteen and two hundred seventy milliseconds. The shortest timer gives the first server a head start."),
            scene("A tie has no winner", Compare, &[
                ("Same timeout", "Candidates may start together", 0.0),
                ("Random timeouts", "One often starts before the rest", 0.0),
            ], "If every timer runs out together each round, the same problem can keep happening. A new random draw changes the order in which servers start asking for votes. Even the server with the largest identifier could happen to go first."),
            scene("Use the time gained", Steps, &[
                ("Ask", "One server’s timer expires", 0.0),
                ("Win", "Collect a majority of votes", 0.0),
                ("Reset", "Heartbeats restart the other timers", 0.0),
            ], "The first server to time out can ask for votes while the others are still waiting. If it wins quickly enough, its heartbeats reset their timers. Randomness makes a tie less likely, although two servers could still start close together."),
        ], "Could a random timeout ever produce two candidates at nearly the same time?",
            "Yes. Two draws can be very close. Randomizing each wait reduces the chance of repeated ties without guaranteeing a winner."),
        "log-matching" => ([
            scene("Can one entry tell us about a whole log?", Compare, &[
                ("Leader", "Index 9, term 4", 0.0),
                ("Follower", "Index 9, term 4", 0.0),
            ], "Open two logs at position nine. Both entries come from term four. Matching both the index and term means these entries contain the same command. There is an even stronger promise. Every entry before position nine must agree as well."),
            scene("Check the previous entry", Flow, &[
                ("Append", "Leader sends the preceding index and term", 0.0),
                ("Check", "Follower looks up that position", 0.0),
                ("Mismatch", "Follower refuses this append", 0.0),
            ], "Imagine adding a tenth entry. The leader includes the index and term at position nine. If the follower has term three there while the leader has term four, the follower refuses the request. This protects the agreement that later entries rely on."),
            scene("Look beyond the command", Steps, &[
                ("Position", "Do the indexes agree?", 0.0),
                ("Origin", "Were both entries made in the same term?", 0.0),
                ("Prefix", "Both matches establish the earlier history", 0.0),
            ], "The same command could appear more than once. Seeing identical command text alone cannot establish shared history. First compare the indexes. Then compare the terms at that index. Only the matching pair gives us the guarantee about all the earlier positions."),
        ], "Which entries must agree if two logs match at index twelve in term five?",
            "The commands at index twelve and all entries before it must agree. This tells us nothing about entries after twelve."),
        "leader-completeness" => ([
            scene("Which log is more current?", Compare, &[
                ("Candidate", "Eight entries, last one from term 3", 0.0),
                ("Voter", "Five entries, last one from term 4", 0.0),
            ], "A candidate has eight entries. A voter has only five. Before voting, compare the terms of their last entries. The candidate ends in term three, the voter in term four. The voter has the more current log and refuses the candidate, even though the candidate has more entries."),
            scene("When length matters", Bars, &[
                ("Candidate", "Entries ending in term 4", 8.0),
                ("Voter", "Entries ending in term 4", 5.0),
            ], "Change one detail. Both final entries now come from term four. Only now does length decide which log is more current. Eight entries beat five, so this candidate passes the log check. It still needs enough votes to become leader."),
            scene("Protect committed entries", Steps, &[
                ("Inspect", "Use the last entry’s term", 0.0),
                ("Break a tie", "Compare lengths only if terms match", 0.0),
                ("Refuse", "Block a candidate with an older log", 0.0),
            ], "A candidate can announce a new election term while carrying a stale log. Check the actual last entry in each log. Refusing candidates whose logs are behind protects the entries already committed when a new leader takes over."),
        ], "A candidate’s final entry is from term two. A voter’s final entry is from term five. Does the length of either log matter?",
            "No. The voter’s last entry is from the later term, so the candidate fails this log check regardless of length."),
        "commit-current-term" => ([
            scene("When are enough copies still insufficient?", Compare, &[
                ("Older entry", "Copies alone cannot commit it", 0.0),
                ("Current entry", "The leader may count replicas", 0.0),
            ], "Imagine a leader in term five finding an entry from term three on most servers. The count alone cannot commit that old entry. A later leader could still overwrite it. A leader can use a replica count to commit entries from its own term."),
            scene("Follow the commit point", Flow, &[
                ("Term 3", "Earlier entry still waiting", 0.0),
                ("Term 5", "A current entry is committed", 0.0),
                ("Earlier entries", "Everything before that entry commits too", 0.0),
            ], "Now put a new entry from term five after the old one. Once the leader commits that new entry, the commit point advances past the waiting entry from term three. Everything before the newly committed entry becomes committed along with it."),
            scene("Check the reason for committing", Steps, &[
                ("Identify", "Which term created the entry?", 0.0),
                ("Compare", "Is that the leader’s current term?", 0.0),
                ("Decide", "Count replicas only for the current term", 0.0),
            ], "When someone says an entry is committed, ask how they know. For a current entry, a leader can count replicas. For an older entry, look farther along the log for a committed current entry that already includes it in the committed prefix."),
        ], "A term seven leader commits its own entry. What happens to a waiting term six entry before it?",
            "The earlier entry commits too. Its status follows from the later commitment, without a separate replica count for the old entry."),
        _ => unreachable!("every sample concept has a video"),
    }
}
