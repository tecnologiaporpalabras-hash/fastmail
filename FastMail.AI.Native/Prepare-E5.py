"""Prepare pinned E5 ONNX and synthetic queries for the strict Windows ML probe.

Run with onnx==1.23.2 and tokenizers==0.23.3. No inference is run here.
"""

import argparse
import hashlib
import json
from pathlib import Path

import onnx
from onnx import TensorProto, helper
from tokenizers import Tokenizer

from embedding_corpus import encode_cases


MODEL_SHA = "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665"
TOKENIZER_SHA = "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39"
SEQUENCE = 128
DIMENSIONS = 384



def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify(path, expected):
    if sha256(path) != expected:
        raise ValueError(f"El archivo oficial no coincide con su SHA-256: {path.name}")


def prepare_graph(source, destination):
    model = onnx.load(source)
    graph = model.graph
    inputs = {item.name: item for item in graph.input}
    if inputs.keys() != {"input_ids", "attention_mask", "token_type_ids"} or len(graph.output) != 1:
        raise ValueError("El contrato del export E5 cambió.")
    for item in inputs.values():
        shape = item.type.tensor_type.shape.dim
        if len(shape) != 2:
            raise ValueError("E5 debe recibir tensores de rango 2.")
        shape[0].dim_value, shape[1].dim_value = 1, SEQUENCE
    hidden = graph.output[0].name
    graph.input.remove(inputs["token_type_ids"])
    graph.initializer.extend([
        helper.make_tensor("token_type_ids", TensorProto.INT64, [1, SEQUENCE], [0] * SEQUENCE),
        helper.make_tensor("e5_eps", TensorProto.FLOAT, [], [1e-12]),
    ])
    graph.node.extend([
        helper.make_node("Cast", ["attention_mask"], ["e5_mask_2d"], to=TensorProto.FLOAT),
        helper.make_node("Unsqueeze", ["e5_mask_2d"], ["e5_mask"], axes=[2]),
        helper.make_node("Mul", [hidden, "e5_mask"], ["e5_masked"]),
        helper.make_node("ReduceSum", ["e5_masked"], ["e5_sum"], axes=[1], keepdims=0),
        helper.make_node("ReduceSum", ["e5_mask_2d"], ["e5_count"], axes=[1], keepdims=1),
        helper.make_node("Div", ["e5_sum", "e5_count"], ["e5_mean"]),
        helper.make_node("Mul", ["e5_mean", "e5_mean"], ["e5_squared"]),
        helper.make_node("ReduceSum", ["e5_squared"], ["e5_squared_norm"], axes=[1], keepdims=1),
        helper.make_node("Sqrt", ["e5_squared_norm"], ["e5_norm"]),
        helper.make_node("Max", ["e5_norm", "e5_eps"], ["e5_safe_norm"]),
        helper.make_node("Div", ["e5_mean", "e5_safe_norm"], ["sentence_embedding"]),
    ])
    del graph.output[:]
    graph.output.extend([helper.make_tensor_value_info("sentence_embedding", TensorProto.FLOAT, [1, DIMENSIONS])])
    model = onnx.shape_inference.infer_shapes(model)
    onnx.checker.check_model(model)
    onnx.save(model, destination)


def prepare_cases(tokenizer_path, destination):
    tokenizer = Tokenizer.from_file(str(tokenizer_path))
    tokenizer.enable_truncation(max_length=SEQUENCE)
    tokenizer.enable_padding(length=SEQUENCE, pad_id=1, pad_token="<pad>")
    cases = encode_cases(lambda text, query: tokenizer.encode(f"{'query' if query else 'passage'}: {text}"))
    destination.write_text(json.dumps(cases, ensure_ascii=False), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    model, tokenizer = args.source / "model.onnx", args.source / "tokenizer.json"
    verify(model, MODEL_SHA)
    verify(tokenizer, TOKENIZER_SHA)
    args.destination.mkdir(parents=True, exist_ok=True)
    graph = args.destination / "e5-static-128.onnx"
    prepare_graph(model, graph)
    prepare_cases(tokenizer, args.destination / "synthetic-cases.json")
    print(json.dumps({"static_graph_sha256": sha256(graph), "shape": [1, SEQUENCE], "dimensions": DIMENSIONS}))


if __name__ == "__main__":
    main()
