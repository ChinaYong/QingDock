"""Assemble the optional Windows x64 English-to-Chinese pack next to QingDock.exe."""

import argparse
import hashlib
import shutil
from pathlib import Path
from urllib.request import urlopen
from uuid import uuid4
from zipfile import ZipFile


PYTHON = "python-3.13.14-embed-amd64.zip"
MODEL = "translate-en_zh-1_9.argosmodel"
WHEEL_BASE = "https://files.pythonhosted.org/packages/"
INPUTS = {
    PYTHON: (
        f"https://www.python.org/ftp/python/3.13.14/{PYTHON}",
        "90b4e5b9898b72d744650524bff92377c367f44bd5fbd09e3148656c080ad907",
    ),
    MODEL: (
        f"https://argos-net.com/v1/{MODEL}",
        "433e7c4f034d87fbe2353161e05f18646d7999452f801a4e1f0378522b9850ab",
    ),
    "ctranslate2-4.9.0-cp313-cp313-win_amd64.whl": (
        WHEEL_BASE + "3f/71/cd84a3e26cf8a932c7826a4e7d45ddbf2e2899880d6dcc5ad4833169e6da/ctranslate2-4.9.0-cp313-cp313-win_amd64.whl",
        "d009840a95a5ced75563da030d1aa79dba85c7f280a658e518d575aed40ef095",
    ),
    "numpy-2.5.5-cp313-cp313-win_amd64.whl": (
        WHEEL_BASE + "45/74/bb9161943fb65caf24e4bb04c788f5c7815e6cb78ac595e7f46781033c82/numpy-2.5.5-cp313-cp313-win_amd64.whl",
        "e0608d1585557b68dcb6a70a41654f7536567960afad79d91752d2863b242b68",
    ),
    "pyyaml-6.0.5-cp313-cp313-win_amd64.whl": (
        WHEEL_BASE + "03/5e/5d53fea63184b75c8feac06df4c6ac13b63df5210fbcd1dbc73a99e4e726/pyyaml-6.0.5-cp313-cp313-win_amd64.whl",
        "3070a496f8da53a60a49c809704bb9114f12ddada9eac7c5adabf7b41dd62230",
    ),
    "sentencepiece-0.2.1-cp313-cp313-win_amd64.whl": (
        WHEEL_BASE + "dd/e9/932b9eae6fd7019548321eee1ab8d5e3b3d1294df9d9a0c9ac517c7b636d/sentencepiece-0.2.1-cp313-cp313-win_amd64.whl",
        "10ed3dab2044c47f7a2e7b4969b0c430420cdd45735d78c8f853191fa0e3148b",
    ),
    "ctranslate2-LICENSE.txt": (
        "https://raw.githubusercontent.com/OpenNMT/CTranslate2/v4.9.0/LICENSE",
        "54aa79d9fe3c09e67a16dcd95b9e88676405a6ec174efda31036983cf7672ecb",
    ),
    "sentencepiece-LICENSE.txt": (
        "https://raw.githubusercontent.com/google/sentencepiece/v0.2.1/LICENSE",
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    ),
}


def get_input(name, cache, staging):
    url, digest = INPUTS[name]
    path = cache / name
    if not path.exists():
        path = staging / name
        with urlopen(url, timeout=60) as source, path.open("wb") as target:
            shutil.copyfileobj(source, target)
    with path.open("rb") as file:
        if hashlib.file_digest(file, "sha256").hexdigest() != digest:
            raise ValueError(f"SHA-256 mismatch for {name}")
    cache.mkdir(parents=True, exist_ok=True)
    if path.parent != cache:
        shutil.copyfile(path, cache / name)
    return cache / name


def assemble(inputs, pack):
    with ZipFile(inputs[PYTHON]) as archive:
        archive.extractall(pack)
    (pack / "python313._pth").write_text("python313.zip\n.\nsite\n", encoding="ascii")

    for filename, path in inputs.items():
        if filename.endswith(".whl"):
            with ZipFile(path) as archive:
                archive.extractall(pack / "site")
        elif filename.endswith("-LICENSE.txt"):
            shutil.copyfile(path, pack / filename)

    model_dir = pack / "model"
    model_dir.mkdir()
    with ZipFile(inputs[MODEL]) as archive:
        # Only the model and tokenizer are needed for single-selection inference.
        for name in ("sentencepiece.model", "model/config.json", "model/model.bin",
                     "model/shared_vocabulary.json", "README.md"):
            with archive.open(f"translate-en_zh-1_9/{name}") as source:
                with (model_dir / Path(name).name).open("wb") as target:
                    shutil.copyfileobj(source, target)
    with (model_dir / "README.md").open("a", encoding="utf-8") as readme:
        readme.write(
            "\n\nSource: https://argos-net.com/v1/translate-en_zh-1_9.argosmodel\n"
            "License: https://creativecommons.org/licenses/by/4.0/\n"
            "QingDock bundles the tokenizer and CTranslate2 weights unchanged.\n"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app_dir", type=Path)
    parser.add_argument("--cache", type=Path, required=True)
    args = parser.parse_args()
    destination = args.app_dir.resolve() / "offline-translation"
    if destination.exists():
        parser.error(f"Pack already exists at {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)

    staging = destination.with_name(f".offline-translation-{uuid4().hex}")
    staging.mkdir()
    try:
        cache = args.cache.resolve()
        inputs = {name: get_input(name, cache, staging) for name in INPUTS}
        pack = staging / "offline-translation"
        assemble(inputs, pack)
        pack.rename(destination)
    finally:
        shutil.rmtree(staging)
    print(destination)


if __name__ == "__main__":
    main()
