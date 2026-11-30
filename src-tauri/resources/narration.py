"""Narration for Manim scenes, spoken by macOS's built-in voices.

    from narration import Narrator

    class Explainer(Scene):
        def construct(self):
            voice = Narrator(self)
            with voice.say("A dashboard refresh starts here."):
                self.play(Create(box))   # the voice plays while this runs

Each line is spoken from where the block starts; if the animations inside
finish first, the scene waits for the voice, so speech never overlaps.
"""

import hashlib
import os
import subprocess
import wave
from contextlib import contextmanager
from pathlib import Path


def best_voice():
    """The voice chosen in Productor's settings, else the best English one installed."""
    chosen = os.environ.get("PRODUCTOR_VOICE")
    if chosen:
        return chosen
    try:
        listing = subprocess.run(["say", "-v", "?"], capture_output=True, text=True).stdout.splitlines()
    except OSError:
        return "Samantha"
    english = [line.split("  ")[0].strip() for line in listing if " en_" in line]
    for quality in ("(Premium)", "(Enhanced)"):
        for name in english:
            if quality in name:
                return name
    return "Samantha"


VOICE = best_voice()


class Narrator:
    def __init__(self, scene, voice=VOICE, rate=None, folder=None):
        self.scene = scene
        self.voice = voice
        self.rate = rate
        self.folder = Path(folder or Path.cwd() / "voice")
        self.folder.mkdir(parents=True, exist_ok=True)

    def clip(self, text):
        """Speaks `text` into a WAV file, once; returns its path and length in seconds."""
        key = hashlib.sha1(f"{self.voice}|{self.rate}|{text}".encode()).hexdigest()[:16]
        path = self.folder / f"{key}.wav"
        if not path.exists():
            args = ["say", "-v", self.voice, "--file-format=WAVE", "--data-format=LEI16@24000", "-o", str(path)]
            if self.rate:
                args += ["-r", str(self.rate)]
            subprocess.run(args + [text], check=True)
        with wave.open(str(path)) as w:
            return path, w.getnframes() / w.getframerate()

    @contextmanager
    def say(self, text, pause=0.3):
        """Speaks `text` while the animations inside the block play, then waits for it to finish."""
        path, length = self.clip(text)
        self.scene.add_sound(str(path))
        start = self.scene.renderer.time
        yield length
        left = length + pause - (self.scene.renderer.time - start)
        if left > 0:
            self.scene.wait(left)
