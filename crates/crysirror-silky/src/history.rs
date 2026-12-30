//! One publication per visible MES wait. The title owns the rewind payload,
//! eviction policy, controls and what happens to older lines after a restore.
pub(crate) struct Line<T> {
    pub speaker: String,
    pub text: String,
    pub voice: Option<String>,
    pub checkpoint: T,
}
impl<T> Line<T> {
    pub fn new(speaker: &str, text: &str, voice: Option<&str>, checkpoint: T) -> Self {
        Self {
            speaker: speaker.to_owned(),
            text: text.to_owned(),
            voice: voice.map(str::to_owned),
            checkpoint,
        }
    }
}
