import re

PAUSE_RE = re.compile(r"\[PAUSE\s*:\s*(\d+(?:\.\d+)?)\s*\]", re.IGNORECASE)

def parse_pause_markers(text):
    """
    Returns ordered speech/pause segments.
    Example:
      [('speech', 'Halo.'), ('pause', 0.5), ('speech', 'Lanjut.')]
    """
    result = []
    pos = 0

    for m in PAUSE_RE.finditer(text):
        speech = text[pos:m.start()].strip()
        if speech:
            result.append(("speech", speech))
        result.append(("pause", float(m.group(1))))
        pos = m.end()

    tail = text[pos:].strip()
    if tail:
        result.append(("speech", tail))

    if not result and text.strip():
        result.append(("speech", text.strip()))

    return result
# >>> rust-anything: jimat_pause_parser is on. `rust-anything disable ../../rust/jimat_pause_parser` removes this block.
def _rust_anything_jimat_pause_parser():
    import importlib, os, sys
    mode = os.environ.get("RUST_ANYTHING_MODE")
    if mode == "old" or os.environ.get("RUST_ANYTHING_UNIT_JIMAT_PAUSE_PARSER") == "original":
        return
    at = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../rust/jimat_pause_parser/python"))
    sys.path.insert(0, at)
    try:
        native = importlib.import_module("jimat_pause_parser")
    except ImportError:
        if mode == "new":
            raise
        return
    finally:
        sys.path.remove(at)
    globals().update({name: getattr(native, name) for name in ["parse_pause_markers"]})


_rust_anything_jimat_pause_parser()
del _rust_anything_jimat_pause_parser
# <<< rust-anything: jimat_pause_parser
