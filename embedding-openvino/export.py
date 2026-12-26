"""export jinaai/jina-code-embeddings-0.5b (pinned revision) to OpenVINO IR.

Weights compressed to FP16. The export is verified before the image is built:
1. the README example of the model card scores the same on PyTorch FP32 (reference) and on the IR;
2. every probe vector of the IR has cosine >= 0.999 with the PyTorch FP32 vector.

Usage: python export.py OUT_DIR
"""
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
import openvino as ov
import torch
from huggingface_hub import snapshot_download
from transformers import AutoModel, AutoTokenizer


REPOSITORY = "jinaai/jina-code-embeddings-0.5b"
REVISION = "4db235132dafbe56a8b9c5f59b59795ecf58a4a7"
QUERY = "Find the most relevant code snippet given the following query:\n"
DOCUMENT = "Candidate code snippet:\n"
# Model card example and its published scores (queries x documents).
EXAMPLE = [QUERY + "print hello world in python", QUERY + "initialize array of 5 zeros in c++",
           DOCUMENT + "print('Hello World!')", DOCUMENT + "int arr[5] = {0, 0, 0, 0, 0};"]
EXPECTED = np.array([[0.8168, 0.1236], [0.1204, 0.5525]])
PROBES = EXAMPLE + [
    DOCUMENT + "fn parse_config(path: &Path) -> Result<Config> { toml::from_str(&fs::read_to_string(path)?) }",
    DOCUMENT + "def fibonacci(n):\n    a, b = 0, 1\n    for _ in range(n):\n        a, b = b, a + b\n    return a",
    QUERY + "read a configuration file and deserialize it",
    DOCUMENT + "x" * 3000,
]


class LastHidden(torch.nn.Module):
    """The model with mask and positions built from tensor operations only.

    TorchScript tracing freezes Python integers: transformers' own mask construction (lengths,
    arange) would turn the example sequence length into a constant. A 4D additive mask is used by
    transformers as given; positions are those of right-padded inputs (0..n-1 per row)."""

    def __init__(self, model):
        super().__init__()
        self.model = model

    def forward(self, input_ids, attention_mask):
        position = torch.cumsum(torch.ones_like(input_ids), dim=1) - 1
        causal = position[:, None, :] <= position[:, :, None]
        allowed = (causal & attention_mask.bool()[:, None, :])[:, None, :, :]
        mask = torch.zeros_like(allowed, dtype=torch.float32).masked_fill(~allowed, torch.finfo(torch.float32).min)
        return self.model(input_ids=input_ids, attention_mask=mask, position_ids=position,
                          cache_position=position[0], use_cache=False).last_hidden_state


def pool(hidden, mask):
    """Last-token pooling (right padding) and L2 normalisation, as the model card."""
    last = mask.sum(axis=1) - 1
    vectors = hidden[np.arange(hidden.shape[0]), last]
    return vectors / np.linalg.norm(vectors, axis=1, keepdims=True)


def main(out):
    out = Path(out)
    source = snapshot_download(REPOSITORY, revision=REVISION)
    tokenizer = AutoTokenizer.from_pretrained(source)
    tokenizer.save_pretrained(out)
    model = AutoModel.from_pretrained(source, torch_dtype=torch.float32).eval()
    wrapper = LastHidden(model)

    def tokens(texts):
        return tokenizer(texts, padding=True, truncation=True, max_length=8192, return_tensors="pt")

    def reference(texts):
        # the untouched model with its own masks, as the model card
        batch = tokens(texts)
        with torch.no_grad():
            hidden = model(**batch).last_hidden_state.numpy()
        return pool(hidden, batch["attention_mask"].numpy())

    trace = tokens(PROBES[:2])
    with torch.no_grad():
        ov_model = ov.convert_model(wrapper, example_input=(trace["input_ids"], trace["attention_mask"]),
                                    input=[("input_ids", ov.PartialShape([-1, -1]), ov.Type.i64),
                                           ("attention_mask", ov.PartialShape([-1, -1]), ov.Type.i64)])
    ov.save_model(ov_model, out / "openvino_model.xml", compress_to_fp16=True)

    compiled = ov.Core().compile_model(out / "openvino_model.xml", "CPU")

    def candidate(texts):
        batch = tokens(texts)
        hidden = compiled({"input_ids": batch["input_ids"].numpy(), "attention_mask": batch["attention_mask"].numpy()})[0]
        return pool(hidden, batch["attention_mask"].numpy())

    # shapes other than the traced one: one short text, an odd batch, every probe (padding)
    cosines = np.concatenate([(reference(texts) * candidate(texts)).sum(axis=1)
                              for texts in (["warm up"], PROBES[3:6], PROBES)])
    reference, candidate = reference(PROBES), candidate(PROBES)
    scores = {name: (v[:2] @ v[2:4].T) for name, v in (("torch", reference), ("openvino", candidate))}
    report = {
        "repository": REPOSITORY, "revision": REVISION, "openvino": ov.get_version(),
        "transformers": __import__("transformers").__version__, "torch": torch.__version__,
        "weights": "fp16", "minCosine": float(cosines.min()),
        "scores": {k: np.round(v, 4).tolist() for k, v in scores.items()}, "expectedScores": EXPECTED.tolist(),
        "files": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(out.iterdir()) if p.is_file()},
    }
    (out / "export-report.json").write_text(json.dumps(report, indent=1) + "\n")
    print(json.dumps(report, indent=1))
    if cosines.min() < 0.999 or np.abs(scores["torch"] - EXPECTED).max() > 0.01 \
            or np.abs(scores["openvino"] - EXPECTED).max() > 0.01:
        raise SystemExit("EXPORT_VERIFICATION_FAILED")


if __name__ == "__main__":
    main(sys.argv[1])
