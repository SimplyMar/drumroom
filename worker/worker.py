"""Local model entry points. Rust owns media, scheduling and mixdown."""
import argparse
import json
import os
from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parent
os.environ.setdefault("TORCH_HOME", str(ROOT / "models" / "torch"))
os.environ.setdefault("HF_HOME", str(ROOT / "models" / "huggingface"))
VOICE = ROOT / "models" / "piper" / "en_US-lessac-medium.onnx"
BEAT = Path(os.environ["TORCH_HOME"]) / "hub" / "checkpoints" / "beat_this-final0.ckpt"
SECTION_MODEL = "harmonix-all"
SECTION_FILES = ROOT / "models" / "allinone"
SECTION_REVISION = "379e5fd010b3fdd0ee8381ff8cbcfa51d70b5c19"


def structure_package():
    from collections import abc
    import collections
    import numpy as np
    import attention
    # madmom 0.16 imports this ABC from its pre-Python 3.10 location.
    collections.MutableSequence = abc.MutableSequence
    for name, dtype in {"float": float, "int": int, "bool": bool, "complex": complex}.items():
        np.__dict__.setdefault(name, dtype)
    attention.install()
    import allin1
    return allin1


def device():
    import torch
    if not torch.cuda.is_available():
        print("Using CPU. Song preparation can take longer.", flush=True)
        torch.set_num_threads(max(1, min(8, (os.cpu_count() or 2) // 2)))
        return "cpu"
    print("CUDA:", torch.cuda.get_device_name(0), flush=True)
    return "cuda"


def section_model(name, gpu):
    import torch
    from allin1.models.allinone import AllInOne
    from allin1.models.loaders import NAME_TO_FILE, load_pretrained_model
    from omegaconf import OmegaConf

    path = SECTION_FILES / NAME_TO_FILE[name]
    if not path.is_file():
        return load_pretrained_model(name, device=gpu)
    checkpoint = torch.load(path, map_location=gpu)
    model = AllInOne(OmegaConf.create(checkpoint["config"])).to(gpu)
    model.load_state_dict(checkpoint["state_dict"])
    return model.eval()


def provision():
    import shutil
    from urllib.request import urlopen
    from demucs.pretrained import get_model
    from beat_this.inference import File2Beats
    from huggingface_hub import hf_hub_download
    from piper_tts import PiperVoice

    gpu = device()
    structure_package()
    from allin1.models.loaders import ENSEMBLE_MODELS, NAME_TO_FILE
    print("Downloading Demucs model", flush=True)
    get_model("htdemucs")
    get_model("htdemucs_ft")
    print("Downloading All-In-One model", flush=True)
    for name in ENSEMBLE_MODELS[SECTION_MODEL]:
        filename = NAME_TO_FILE[name]
        if not (SECTION_FILES / filename).is_file() and os.environ.get("HF_HUB_OFFLINE") != "1":
            # A local directory avoids Hugging Face cache links on Windows.
            hf_hub_download(
                repo_id="taejunkim/allinone",
                filename=filename,
                revision=SECTION_REVISION,
                local_dir=SECTION_FILES,
            )
        section_model(name, gpu)
    print("Downloading Beat This! model", flush=True)
    File2Beats(device=gpu, dbn=False)
    print("Downloading Piper voice", flush=True)
    VOICE.parent.mkdir(parents=True, exist_ok=True)
    url = "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/"
    for filename in (VOICE.name, VOICE.name + ".json"):
        target = VOICE.parent / filename
        if not target.is_file():
            partial = target.with_suffix(target.suffix + ".partial")
            with urlopen(url + filename, timeout=60) as source, partial.open("wb") as output:
                shutil.copyfileobj(source, output)
            partial.replace(target)
    PiperVoice.load(VOICE)
    print("Audio worker and local model files are ready", flush=True)


def separate(source, directory, model):
    from demucs.separate import main
    gpu = device()
    main(["--device", gpu, "--name", model, "--float32", "--shifts", "0",
          "--out", str(directory), str(source)])


def beat_grid(source, rhythm, gpu):
    import numpy as np
    from beat_this.inference import File2Beats

    detector = File2Beats(checkpoint_path=str(BEAT), device=gpu, dbn=False)
    print("Beat This!: comparing drums + bass with the original mix", flush=True)
    stem_beats, stem_downbeats = detector(str(rhythm))
    mix_beats, mix_downbeats = detector(str(source))

    def gaps(beats):
        if len(beats) < 2:
            return float("inf")
        intervals = np.diff(beats)
        step = np.median(intervals)
        # An interval close to two or more expected beats suggests a missed pulse.
        return np.maximum(intervals / step - 1.65, 0).sum()

    use_mix = len(mix_beats) >= 2 and (
        len(stem_beats) < 2
        or gaps(mix_beats) + 1 < gaps(stem_beats)
        or (mix_beats[0] < stem_beats[0] - 2 * np.median(np.diff(mix_beats))
            and gaps(mix_beats) <= gaps(stem_beats) + 1)
    )
    if use_mix:
        print("Beat This!: using the original mix grid for better beat coverage", flush=True)
        return mix_beats, mix_downbeats
    print("Beat This!: using the drums + bass grid", flush=True)
    return stem_beats, stem_downbeats


def analyze(source, stems, rhythm, output):
    import numpy as np
    import torch

    gpu = device()
    structure_package()
    from allin1.config import HARMONIX_LABELS
    from allin1.models.loaders import ENSEMBLE_MODELS
    from allin1.postprocessing import postprocess_functional_structure
    from allin1.spectrogram import extract_spectrograms
    from allin1.typings import AllInOneOutput, Segment

    print("All-In-One: extracting four stem spectrograms", flush=True)
    spectrum, = extract_spectrograms(
        [stems / "htdemucs" / source.stem], output.parent / "spectrograms", multiprocess=False,
    )
    folds = ENSEMBLE_MODELS[SECTION_MODEL]
    features = torch.from_numpy(np.load(spectrum)).unsqueeze(0).to(gpu)
    boundary = functions = None
    with torch.inference_mode():
        for index, fold in enumerate(folds, 1):
            print(f"All-In-One: section model {index}/{len(folds)}", flush=True)
            model = section_model(fold, gpu)
            config = model.cfg
            prediction = model(features)
            if boundary is None:
                boundary = prediction.logits_section.cpu().clone()
                functions = prediction.logits_function.cpu().clone()
            else:
                boundary.add_(prediction.logits_section.cpu())
                functions.add_(prediction.logits_function.cpu())
            del model, prediction

        logits = AllInOneOutput(logits_section=boundary / len(folds), logits_function=functions / len(folds))
        probabilities = logits.logits_function[0].softmax(0)
        try:
            sections = postprocess_functional_structure(logits, config)
        except IndexError:
            # Upstream indexes the first boundary even when a short clip has none.
            duration = features.shape[-2] * config.hop_size / config.sample_rate
            label = HARMONIX_LABELS[probabilities.mean(1).argmax().item()]
            sections = [Segment(0.0, duration, label)]

        meaningful = [s for s in sections if s.end - s.start >= 1.0
                      and s.label not in {"start", "end", "silence"}]
        uniform_solo = len(meaningful) > 1 and all(s.label == "solo" for s in meaningful)
        frame_rate = config.sample_rate / config.hop_size
        rows = []
        for section in sections:
            start = round(section.start * frame_rate)
            end = max(start + 1, round(section.end * frame_rate))
            strength = probabilities[HARMONIX_LABELS.index(section.label), start:end].mean().item()
            label = section.label
            if (label == "solo" and uniform_solo) or (label == "chorus" and strength < 2 / 3):
                label = "section change"
            rows.append({"start": float(section.start), "end": float(section.end),
                         "label": label, "confidence": strength if np.isfinite(strength) else None})
    del features
    if gpu == "cuda":
        torch.cuda.empty_cache()
    beats, downbeats = beat_grid(source, rhythm, gpu)
    output.write_text(json.dumps({
        "beats": [float(t) for t in beats],
        "downbeats": [float(t) for t in downbeats],
        "sections": rows,
    }, allow_nan=False), encoding="utf-8")


def speak(manifest):
    import wave
    from piper_tts import PiperVoice

    voice = PiperVoice.load(VOICE)
    rows = json.loads(manifest.read_text(encoding="utf-8"))
    for row in rows:
        path = Path(row["path"])
        print("Piper: " + row["text"], flush=True)
        with wave.open(str(path), "wb") as output:
            voice.synthesize_wav(row["text"], output)


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("setup")
    sep = commands.add_parser("separate")
    sep.add_argument("source", type=Path)
    sep.add_argument("directory", type=Path)
    sep.add_argument("--model", default="htdemucs", choices=["htdemucs", "htdemucs_ft"])
    mir = commands.add_parser("analyze")
    for name in ("source", "stems", "rhythm", "output"):
        mir.add_argument(name, type=Path)
    commands.add_parser("speak").add_argument("manifest", type=Path)
    args = parser.parse_args()
    if args.command == "setup":
        provision()
        return
    os.environ["HF_HUB_OFFLINE"] = "1"
    if args.command == "separate":
        # Torch uses its cache for cached official weights. Reject a missing model locally.
        import torch
        from demucs.pretrained import _parse_remote_files
        definitions = Path(__import__("demucs").__file__).parent / "remote"
        remote = _parse_remote_files(definitions / "files.txt")
        import yaml
        with (definitions / (args.model + ".yaml")).open() as spec:
            members = yaml.safe_load(spec)["models"]
        cache = Path(torch.hub.get_dir()) / "checkpoints"
        if not all((cache / remote[member].rsplit("/", 1)[-1]).is_file() for member in members):
            raise RuntimeError("Demucs model files are missing. Run setup-worker.ps1.")
        separate(args.source, args.directory, args.model)
    elif args.command == "analyze":
        analyze(args.source, args.stems, args.rhythm, args.output)
    else:
        speak(args.manifest)


if __name__ == "__main__":
    main()
