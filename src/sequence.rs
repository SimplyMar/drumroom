//! Percussion events expressed as absolute frames in the source session.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Debug)]
pub struct Hit {
    pub at: u64,
    pub note: u8,
    pub velocity: u8,
}
pub fn valid(notes: &[Hit], frames: u64) -> bool {
    notes.len() <= 100_000
        && notes.windows(2).all(|w| w[0].at <= w[1].at)
        && notes
            .iter()
            .all(|n| n.at < frames && n.note < 128 && (1..128).contains(&n.velocity))
}
