"""Sidecar worker JSONL untuk AI TTS (VoxCPM2 & Draft TTS Edge).

Dipanggil oleh aplikasi desktop Rust `jimat-studio.exe` melalui stdin/stdout JSONL
sehingga binary Windows GUI tidak perlu menautkan `python312.dll`.
"""

from __future__ import annotations

import json
import os
import sys
import traceback
from pathlib import Path

APP_DIR = Path(__file__).resolve().parent.parent
if str(APP_DIR) not in sys.path:
    sys.path.insert(0, str(APP_DIR))

from engine.draft_tts_engine import DraftTTSEngine  # noqa: E402
from engine.voxcpm_engine import VoxCPMEngine  # noqa: E402

DRAFT_VOICES = [
    "id-ID-GadisNeural",
    "id-ID-ArdiNeural",
]


def _configure_cpu_threads() -> None:
    raw = os.environ.get("JIMAT_TORCH_THREADS") or os.environ.get("OMP_NUM_THREADS") or ""
    if not raw:
        return
    try:
        n = max(1, int(raw))
        import torch

        if not torch.cuda.is_available():
            torch.set_num_threads(n)
    except Exception:
        pass


def emit(payload: dict) -> None:
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main() -> int:
    voxcpm: VoxCPMEngine | None = None
    draft: DraftTTSEngine | None = None

    emit({"type": "ready", "pid": os.getpid()})

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        req_id = None
        try:
            req = json.loads(line)
            req_id = req.get("id")
            cmd = req.get("cmd")

            if cmd == "ping":
                emit({"id": req_id, "type": "done", "ok": True, "message": "pong"})

            elif cmd == "list_draft_voices":
                emit({"id": req_id, "type": "done", "ok": True, "voices": list(DRAFT_VOICES)})

            elif cmd == "load_voxcpm":
                _configure_cpu_threads()
                device_req = str(req.get("device") or "auto")
                device = None if device_req == "auto" else device_req
                model_id = str(req.get("model_dir") or "openbmb/VoxCPM2")
                if voxcpm is None:
                    voxcpm = VoxCPMEngine(model_id=model_id, device=device)
                emit({"id": req_id, "type": "progress", "pct": 10, "message": "Memuat model VoxCPM2..."})
                voxcpm.load()
                emit({"id": req_id, "type": "done", "ok": True, "info": voxcpm.check_environment()})

            elif cmd == "generate_voxcpm":
                _configure_cpu_threads()
                if voxcpm is None or voxcpm.model is None:
                    voxcpm = voxcpm or VoxCPMEngine()
                    emit({"id": req_id, "type": "progress", "pct": 5, "message": "Memuat model VoxCPM2..."})
                    voxcpm.load()
                text = str(req.get("text") or "")
                out_path = str(req.get("output_path") or "")
                ref_audio = req.get("reference_audio")
                ref_text = req.get("reference_text")
                cfg_value = float(req.get("cfg_value", 2.0))
                steps = int(req.get("inference_timesteps", 10))
                res = voxcpm.generate(
                    text=text,
                    reference_wav=ref_audio,
                    reference_transcript=ref_text,
                    output_wav=out_path,
                    cfg_value=cfg_value,
                    inference_timesteps=steps,
                    normalize=False,
                    trim_silence=True,
                    normalize_id_text=False,
                    progress_cb=lambda pct: emit(
                        {
                            "id": req_id,
                            "type": "progress",
                            "pct": int(pct),
                            "message": f"Sintesis VoxCPM2 ({int(pct)}%)",
                        }
                    ),
                )
                emit({"id": req_id, "type": "done", "ok": True, "result": res, "output_path": out_path})

            elif cmd == "generate_draft":
                voice = str(req.get("voice") or "id-ID-GadisNeural")
                if draft is None:
                    draft = DraftTTSEngine(voice=voice)
                else:
                    draft.voice = voice
                if draft.model is None:
                    draft.load()
                text = str(req.get("text") or "")
                out_path = str(req.get("output_path") or "")
                res = draft.generate(
                    text=text,
                    output_wav=out_path,
                    trim_silence=True,
                    normalize_id_text=False,
                    progress_cb=lambda pct: emit(
                        {
                            "id": req_id,
                            "type": "progress",
                            "pct": int(pct),
                            "message": f"Sintesis Draft TTS ({int(pct)}%)",
                        }
                    ),
                )
                emit({"id": req_id, "type": "done", "ok": True, "result": res, "output_path": out_path})

            elif cmd == "shutdown":
                emit({"id": req_id, "type": "done", "ok": True})
                return 0

            else:
                emit({"id": req_id, "type": "error", "error": f"Perintah tidak dikenal: {cmd}"})

        except Exception as exc:
            emit(
                {
                    "id": req_id,
                    "type": "error",
                    "error": str(exc),
                    "traceback": traceback.format_exc(),
                }
            )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
