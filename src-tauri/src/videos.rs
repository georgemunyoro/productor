//! Short explanatory videos, made by agents with Manim and played in the
//! chat. Each chat keeps its videos in a folder of its own, outside any
//! repository, so rendering never touches the user's code.

use std::path::PathBuf;

use crate::productor_dir;

/// Where every chat's videos live.
pub fn root() -> Result<PathBuf, String> {
    Ok(productor_dir()?.join("videos"))
}

/// Where one chat's scenes and renders go.
pub fn dir(chat_id: &str) -> Result<PathBuf, String> {
    Ok(root()?.join(chat_id))
}

/// The helper scenes import to narrate themselves, kept beside every
/// chat's folder so a render can find it.
const NARRATION: &str = include_str!("../resources/narration.py");

/// Puts the narration helper where scenes look for it. Rewritten on every
/// launch so it matches this version of the app.
pub fn install_helper() -> Result<(), String> {
    let root = root()?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    std::fs::write(root.join("narration.py"), NARRATION).map_err(|e| e.to_string())
}

/// Tells the agent it can explain with a narrated video or a spoken clip,
/// and how.
pub fn prompt(chat_id: &str) -> Option<String> {
    let root = root().ok()?;
    let root = root.to_string_lossy();
    let dir = dir(chat_id).ok()?;
    let dir = dir.to_string_lossy();
    Some(format!(
        "You can explain with a short narrated video. When the user asks for a video or an animation, or a \
moving diagram would make something much easier to grasp (how data flows through a system, how an algorithm \
proceeds, what a change does step by step), make one with Manim Community Edition:\n\
- Write the scene in {dir}/<name>.py and render it with \
`PYTHONPATH={root} uvx --python 3.12 --from manim manim -qm --media_dir {dir}/media {dir}/<name>.py <SceneClass>`. \
The first render of the day can take a couple of minutes while Manim is fetched.\n\
- Narrate it, unless the user asks for no sound: `from narration import Narrator`, `voice = Narrator(self)` in \
`construct`, then wrap each step in `with voice.say(\"One or two plain spoken sentences.\"):` around the \
animations it describes. The voice plays while they run and the scene waits for it to finish. Say what the \
picture means rather than reading the on-screen text aloud; keep the text on screen short.\n\
- LaTeX is not installed: use Text and MarkupText, never Tex or MathTex.\n\
- Keep it under a minute and easy to follow: large text, one idea at a time, every shape labelled with \
what it stands for, real names from the code.\n\
- For something to listen to without pictures (\"read this to me\", \"explain it as audio\"), speak it into \
{dir}/<name>.m4a with `say --file-format=m4af -o {dir}/<name>.m4a \"$(cat script.txt)\"`, adding \
`-v \"$PRODUCTOR_VOICE\"` when that variable is set.\n\
- Show either by ending your message with a block in exactly this form, which the app plays in the chat:\n\
```productor-video\n{{\"path\": \"<absolute path of the .mp4 or .m4a>\", \"title\": \"What it shows, in a few words\"}}\n```"
    ))
}

/// The English voices installed, for choosing one in settings.
pub fn voices() -> Vec<String> {
    let Ok(output) = std::process::Command::new("say").args(["-v", "?"]).output() else { return Vec::new() };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(" en_"))
        .filter_map(|line| line.split("  ").next().map(|name| name.trim().to_string()))
        // The novelty voices ("Bubbles", "Bad News") are no use for explaining.
        .filter(|name| !NOVELTY.contains(&name.split(" (").next().unwrap_or(name)))
        .collect()
}

const NOVELTY: &[&str] = &[
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos", "Good News", "Jester", "Junior", "Organ",
    "Superstar", "Trinoids", "Whisper", "Wobble", "Zarvox", "Ralph", "Kathy", "Fred",
];

/// A reminder sent with a message that asks for a video. A conversation
/// keeps the instructions it started with, so one that began before these
/// would not know them, and would build its own way of making videos that
/// the app cannot play.
pub fn note_for(message: &str, chat_id: &str) -> Option<String> {
    if message.contains("productor-video") {
        return None;
    }
    let lower = message.to_lowercase();
    let asks = ["video", "animation", "animate", "manim", "narrat", "voiceover", "audio", "read this to me", "read it to me", "out loud", "aloud"]
        .iter()
        .any(|w| lower.contains(w));
    asks.then(|| prompt(chat_id)).flatten()
}

/// Whether `path` is a video an agent rendered, which the app may play or
/// open; anything else is refused.
pub fn is_video(path: &str) -> bool {
    let Ok(root) = root() else { return false };
    let path = PathBuf::from(path);
    let inside = match (path.canonicalize(), root.canonicalize()) {
        (Ok(path), Ok(root)) => path.starts_with(root),
        _ => false,
    };
    let playable = ["mp4", "mov", "m4a", "mp3", "wav", "aiff"];
    inside && path.extension().is_some_and(|e| playable.iter().any(|p| e.eq_ignore_ascii_case(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rendered_videos_can_be_opened() {
        let home = std::env::temp_dir().join(format!("productor-videos-{}", uuid::Uuid::new_v4()));
        std::env::set_var("PRODUCTOR_HOME", &home);
        let chat = dir("c1").unwrap();
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(chat.join("flow.mp4"), b"").unwrap();
        std::fs::write(chat.join("scene.py"), b"").unwrap();
        assert!(is_video(&chat.join("flow.mp4").to_string_lossy()));
        assert!(!is_video(&chat.join("scene.py").to_string_lossy()), "not a video");
        assert!(!is_video(&chat.join("../../elsewhere.mp4").to_string_lossy()), "outside the videos folder");
        assert!(!is_video("/etc/hosts"));
        assert!(prompt("c1").unwrap().contains(&*chat.to_string_lossy()));
        assert!(note_for("make short little videos for each of these", "c1").is_some());
        assert!(note_for("fix the failing test", "c1").is_none());
        assert!(note_for("can you read this to me?", "c1").is_some());
        std::fs::write(chat.join("story.m4a"), b"").unwrap();
        assert!(is_video(&chat.join("story.m4a").to_string_lossy()), "spoken clips play too");
        install_helper().unwrap();
        assert!(dir("c1").unwrap().parent().unwrap().join("narration.py").exists());
        std::env::remove_var("PRODUCTOR_HOME");
        let _ = std::fs::remove_dir_all(home);
    }
}

#[cfg(test)]
mod live {
    /// Prints what an agent in chat "video-test" is told about videos.
    #[test]
    #[ignore]
    fn print_the_prompt() {
        println!("{}", super::prompt("video-test").unwrap());
    }
}
