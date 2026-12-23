#!/usr/bin/env python3
"""Local XTTS-v2 speech server for Nova (S1/S4).

Embedded in the app (`include_str!` from `xtts.rs`) and written into the app
data folder on first use, then run with the spike venv's Python
(`~/.local/share/nova-tts/venv/bin/python`). Only the HTTP layer is stdlib:
torch and coqui-tts are imported lazily on the model-loading thread so
`GET /health` answers 503 while the model loads.

Environment (set by Nova when it spawns this script; measured 2026-12-22):
  HSA_OVERRIDE_GFX_VERSION=11.0.0
      Mandatory on the torch 2.5.1+rocm6.2 wheel: the RX 7600 is gfx1102 and
      ROCm only sees it when asked for gfx1100.
  TORCH_ROCM_AOTRITON_ENABLE_EXPERIMENTAL=1
      Best measured cell: fp32 + AOTRITON RTF 3.59 (vs 6.53 on 2.8 native).
  COQUI_TOS_AGREED=1
      Skips coqui's interactive TOS prompt.
Every half-precision cell crashes on this stack (fp16 -> HSA_STATUS_ERROR_*,
bf16 -> segfault), so the model stays in its default fp32 dtype.

Endpoints (bound to 127.0.0.1 only):
  GET  /health  -> 200 "ok" once the model is loaded, 503 while loading
  POST /tts     JSON {text, reference_path, language}
                -> raw i16le mono 24 kHz PCM, X-Sample-Rate: 24000
"""

import array
import json
import os
import re
import signal
import sys
import threading
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SAMPLE_RATE = 24000
DEFAULT_PORT = 8477
DEFAULT_LANGUAGE = "es"
MAX_TEXT_CHARS = 2000
MAX_BODY_BYTES = 1 << 20
MAX_CHUNK_CHARS = 240
MODEL_NAME = "tts_models/multilingual/multi-dataset/xtts_v2"

# Guards the model pointer and its readiness/error state for /health.
_state_lock = threading.Lock()
# One synthesis at a time: XTTS-v2 needs ~2.15 GB VRAM and the GPU is shared
# with games, so concurrent requests would only risk OOM.
_synth_lock = threading.Lock()
_model = None
_model_ready = False
_model_error = None

# Split after sentence enders followed by whitespace, at newlines, and before
# the Spanish opening marks so "Hola. ¿Qué tal?" yields two chunks.
_SENTENCE_BREAK = re.compile(r"(?<=[.!?…])\s+|\n+")
_SPANISH_BOUNDARY = re.compile(r"(?=[¡¿])")


def log(message):
    print(f"xtts-server: {message}", file=sys.stderr, flush=True)


def _split_long_chunk(chunk):
    """Break a run-on chunk at word boundaries so it fits the model context."""
    if len(chunk) <= MAX_CHUNK_CHARS:
        return [chunk]
    pieces = []
    rest = chunk
    while len(rest) > MAX_CHUNK_CHARS:
        cut = rest.rfind(" ", 0, MAX_CHUNK_CHARS + 1)
        if cut <= 0:
            cut = rest.rfind(",", 0, MAX_CHUNK_CHARS + 1)
        if cut <= 0:
            cut = MAX_CHUNK_CHARS
        head = rest[:cut].strip()
        if head:
            pieces.append(head)
        rest = rest[cut:].strip()
    if rest:
        pieces.append(rest)
    return pieces


def split_sentences(text):
    """Split reply text into non-empty sentence chunks for bounded memory."""
    chunks = []
    for line in _SENTENCE_BREAK.split(text):
        for part in _SPANISH_BOUNDARY.split(line):
            part = part.strip()
            if part:
                chunks.extend(_split_long_chunk(part))
    return chunks


def encode_pcm16le(samples):
    """Encode f32 samples in [-1, 1] as signed 16-bit little-endian PCM."""
    pcm = array.array("h")
    for sample in samples:
        clipped = max(-1.0, min(1.0, float(sample)))
        pcm.append(int(round(clipped * 32767.0)))
    if sys.byteorder != "little":
        pcm.byteswap()
    return pcm.tobytes()


def load_model():
    """Load the XTTS-v2 model once on a background thread."""
    global _model, _model_ready, _model_error
    try:
        log(f"loading {MODEL_NAME} ...")
        import torch
        from TTS.api import TTS

        model = TTS(MODEL_NAME)
        if torch.cuda.is_available():
            log(f"using cuda device {torch.cuda.get_device_name(0)}")
            model.to("cuda")
        else:
            # The reply path is GPU-only (S2/S6); log loudly so a misconfigured
            # env is visible in the server log instead of silently crawling.
            log("WARNING: torch cannot see the GPU; running on CPU is far too slow for replies")
        with _state_lock:
            _model = model
            _model_ready = True
        log("model loaded")
    except Exception as exc:  # noqa: BLE001 - any load failure is reported via /health
        detail = f"model load failed: {type(exc).__name__}: {exc}"
        log(detail)
        traceback.print_exc(file=sys.stderr)
        with _state_lock:
            _model_error = detail


class SynthesisError(Exception):
    """A chunk failed to synthesize; the request answers 500 with the message."""


def synthesize(text, reference_path, language):
    """Synthesize sentence by sentence and concatenate the f32 samples."""
    chunks = split_sentences(text)
    if not chunks:
        raise SynthesisError("text has no speakable characters")
    with _state_lock:
        model = _model
    if model is None:
        raise SynthesisError("model is not loaded")
    pieces = []
    with _synth_lock:
        for index, chunk in enumerate(chunks, 1):
            try:
                wav = model.tts(text=chunk, speaker_wav=reference_path, language=language)
            except Exception as exc:  # noqa: BLE001 - isolate the failing chunk
                log(f"chunk {index}/{len(chunks)} failed: {exc}")
                raise SynthesisError(
                    f"sentence {index}/{len(chunks)} failed: {type(exc).__name__}: {exc}"
                ) from exc
            pieces.extend(wav)
    if not pieces:
        raise SynthesisError("the model produced no audio")
    return pieces


def validate(payload):
    """Validate one /tts JSON object and return (text, reference_path, language)."""
    text = payload.get("text")
    if not isinstance(text, str) or not text.strip():
        raise ValueError("text is required and must be a non-empty string")
    text = text.strip()
    if len(text) > MAX_TEXT_CHARS:
        raise ValueError(f"text is too long (max {MAX_TEXT_CHARS} characters)")

    reference_path = payload.get("reference_path")
    if not isinstance(reference_path, str) or not reference_path.strip():
        raise ValueError("reference_path is required")
    reference_path = reference_path.strip()
    if not os.path.isfile(reference_path):
        raise ValueError(f"reference_path does not exist: {reference_path}")

    language = payload.get("language", DEFAULT_LANGUAGE)
    if language is None or (isinstance(language, str) and not language.strip()):
        language = DEFAULT_LANGUAGE
    if not isinstance(language, str):
        raise ValueError("language must be a string")
    return text, reference_path, language.strip()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        log(f"{self.address_string()} {fmt % args}")

    def _send(self, status, content_type, body, extra=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        if extra:
            for name, value in extra.items():
                self.send_header(name, value)
        self.end_headers()
        self.close_connection = True
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the client went away; not an error for the server

    def _send_text(self, status, message):
        self._send(status, "text/plain; charset=utf-8", message.encode("utf-8"))

    def do_GET(self):
        if self.path.split("?", 1)[0] != "/health":
            self._send_text(404, "not found")
            return
        with _state_lock:
            ready = _model_ready and _model is not None
            error = _model_error
        if ready:
            self._send_text(200, "ok")
        elif error:
            self._send(503, "text/plain; charset=utf-8", error.encode("utf-8"))
        else:
            self._send_text(503, "loading")

    def do_POST(self):
        if self.path.split("?", 1)[0] != "/tts":
            self._send_text(404, "not found")
            return
        try:
            payload = self._read_json()
            text, reference_path, language = validate(payload)
        except ValueError as exc:
            self._send_text(400, str(exc))
            return
        with _state_lock:
            ready = _model_ready and _model is not None
            error = _model_error
        if not ready:
            self._send_text(503, error or "model is still loading")
            return
        try:
            samples = synthesize(text, reference_path, language)
            body = encode_pcm16le(samples)
        except SynthesisError as exc:
            self._send_text(500, str(exc))
            return
        except Exception as exc:  # noqa: BLE001 - never let a request kill the server
            log(f"unexpected synthesis failure: {exc}")
            traceback.print_exc(file=sys.stderr)
            self._send_text(500, f"unexpected synthesis failure: {exc}")
            return
        self._send(
            200,
            "application/octet-stream",
            body,
            {"X-Sample-Rate": str(SAMPLE_RATE)},
        )

    def _read_json(self):
        raw_length = self.headers.get("Content-Length")
        try:
            length = int(raw_length) if raw_length is not None else 0
        except ValueError as exc:
            raise ValueError("invalid Content-Length") from exc
        if length <= 0:
            raise ValueError("empty request body")
        if length > MAX_BODY_BYTES:
            raise ValueError(f"request body too large (max {MAX_BODY_BYTES} bytes)")
        raw = self.rfile.read(length)
        try:
            payload = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise ValueError(f"request body is not valid JSON ({exc})") from exc
        if not isinstance(payload, dict):
            raise ValueError("request body must be a JSON object")
        return payload


def parse_port():
    raw = os.environ.get("XTTS_PORT", str(DEFAULT_PORT)).strip()
    try:
        port = int(raw)
    except ValueError as exc:
        raise SystemExit(f"xtts-server: invalid XTTS_PORT={raw!r}") from exc
    if not 1 <= port <= 65535:
        raise SystemExit(f"xtts-server: XTTS_PORT must be 1-65535, got {port}")
    return port


def main():
    port = parse_port()
    # Loopback only: the server has no authentication and accepts local paths.
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    stop = threading.Event()

    def request_stop(signum, _frame):
        log(f"received signal {signum}, shutting down")
        stop.set()

    signal.signal(signal.SIGTERM, request_stop)
    signal.signal(signal.SIGINT, request_stop)

    threading.Thread(target=load_model, name="xtts-model-load", daemon=True).start()
    serving = threading.Thread(
        target=server.serve_forever, name="xtts-http", daemon=True
    )
    serving.start()
    log(f"listening on http://127.0.0.1:{port} (model loads in the background)")
    stop.wait()
    server.shutdown()
    server.server_close()
    log("stopped")


if __name__ == "__main__":
    main()
