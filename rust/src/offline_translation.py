"""Read one English selection from stdin and return its Chinese translation."""

import re
import sys
from pathlib import Path

import ctranslate2
import sentencepiece


MAX_BYTES = 12_000
MAX_SOURCE_TOKENS = 150
SENTENCE_END = re.compile(r"(?<=[.!?…])\s+")


def source_batches(line, tokenizer):
    # Keep paragraphs intact and keep every token in long sentences. The
    # model tends to omit parts of the input above its training length.
    for sentence in SENTENCE_END.split(line.strip()):
        tokens = tokenizer.encode(sentence, out_type=str)
        for offset in range(0, len(tokens), MAX_SOURCE_TOKENS):
            yield tokens[offset:offset + MAX_SOURCE_TOKENS]


def main():
    selection = sys.stdin.buffer.read(MAX_BYTES + 1)
    if not 0 < len(selection) <= MAX_BYTES:
        return 1
    model = Path("model")
    tokenizer = sentencepiece.SentencePieceProcessor(
        model_file=str(model / "sentencepiece.model")
    )
    translator = ctranslate2.Translator(
        str(model), device="cpu", compute_type="int8", intra_threads=2
    )
    paragraphs = []
    for line in selection.decode("utf-8").splitlines():
        batch = list(source_batches(line, tokenizer))
        results = translator.translate_batch(
            batch, beam_size=2, max_input_length=0, max_decoding_length=256,
        ) if batch else []
        parts = [
            tokenizer.decode(result.hypotheses[0]).replace("▁", " ").strip()
            for result in results
        ]
        if any(not part for part in parts):
            return 1
        paragraphs.append(" ".join(parts))
    sys.stdout.buffer.write("\n".join(paragraphs).strip().encode("utf-8"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
