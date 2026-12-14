"""Prepare IBM Granite 97M Multilingual R2 for strict QNN HTP execution."""

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper
from onnx.reference import ReferenceEvaluator
from tokenizers import Tokenizer

from embedding_corpus import encode_cases


MODEL_SHA = "68e592b160673d30250824c1116bc6ab33f70efb22b97c9e1d7ce1e69c1c9d70"
TOKENIZER_SHA = "4f2842d568e2724370aec203652a42ac783c7937f8347a1a2cc7506d71f1582f"
SEQUENCE = 128
DIMENSIONS = 384
PAD_TOKEN = "<|endoftext|>"


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def keep_used_nodes(graph):
    needed = {value.name for value in graph.output}
    live = []
    for node in reversed(graph.node):
        if needed.intersection(node.output):
            live.append(node)
            needed.update(node.input)
    weights = [value for value in graph.initializer if value.name in needed]
    del graph.node[:], graph.initializer[:], graph.value_info[:]
    graph.node.extend(reversed(live))
    graph.initializer.extend(weights)


def fold_static_shapes(model):
    # RoPE, reshape sizes and slice bounds depend only on static shapes.
    while True:
        model = onnx.shape_inference.infer_shapes(model, data_prop=True)
        graph = model.graph
        shapes = {
            value.name: tuple(dim.dim_value for dim in value.type.tensor_type.shape.dim)
            for value in [*graph.input, *graph.value_info]
            if value.type.tensor_type.HasField("shape")
            and all(dim.HasField("dim_value") for dim in value.type.tensor_type.shape.dim)
        }
        constants = {
            value.name: numpy_helper.to_array(value) for value in graph.initializer
            if not value.dims or np.prod(value.dims) < 100_000
        }
        remaining = []
        for node in graph.node:
            if node.op_type == "Shape" and node.input[0] in shapes:
                indices = {attribute.name: attribute.i for attribute in node.attribute}
                values = [np.array(shapes[node.input[0]][indices.get("start"):indices.get("end")], dtype=np.int64)]
            elif all(name in constants for name in node.input):
                values = ReferenceEvaluator(node, opsets={"": 18}).run(None, constants)
            else:
                remaining.append(node)
                continue
            additions = dict(zip(node.output, values, strict=True))
            constants.update(additions)
            graph.initializer.extend(numpy_helper.from_array(value, name) for name, value in additions.items())
        if len(remaining) == len(graph.node):
            return model
        del graph.node[:]
        graph.node.extend(remaining)
        keep_used_nodes(graph)


def prepare_graph(source, destination):
    model = onnx.load(source)
    graph = model.graph
    inputs = {value.name: value for value in graph.input}
    if inputs.keys() != {"input_ids", "attention_mask"} or [v.name for v in graph.output] != ["last_hidden_state"]:
        raise ValueError("El contrato del export Granite cambió.")
    for name, dtype in (("input_ids", TensorProto.INT32), ("attention_mask", TensorProto.FLOAT)):
        inputs[name].type.CopyFrom(helper.make_tensor_type_proto(dtype, [1, SEQUENCE]))

    nodes = list(graph.node)
    del graph.node[:]
    indices = np.arange(SEQUENCE)
    outside_window = np.abs(indices[:, None] - indices[None, :]) > 64
    graph.initializer.extend([
        helper.make_tensor("granite_one", TensorProto.FLOAT, [], [1]),
        helper.make_tensor("granite_block", TensorProto.FLOAT, [], [-10_000]),
        helper.make_tensor("granite_key_shape", TensorProto.INT64, [4], [1, 1, 1, SEQUENCE]),
        numpy_helper.from_array((-10_000 * outside_window).astype(np.float32)[None, None], "granite_window"),
        helper.make_tensor("granite_cls", TensorProto.INT32, [], [0]),
        helper.make_tensor("granite_axis", TensorProto.INT64, [1], [1]),
        helper.make_tensor("granite_epsilon", TensorProto.FLOAT, [], [1e-6]),
    ])
    graph.node.extend([
        helper.make_node("Sub", ["granite_one", "attention_mask"], ["granite_pad"]),
        helper.make_node("Mul", ["granite_pad", "granite_block"], ["granite_key_scores"]),
        helper.make_node("Reshape", ["granite_key_scores", "granite_key_shape"], ["/Where_1_output_0"]),
        helper.make_node("Add", ["/Where_1_output_0", "granite_window"], ["/Where_2_output_0"]),
    ])
    graph.node.extend(node for node in nodes if node.name not in {"/Where_1", "/Where_2"})
    # IBM uses the first token as the embedding, followed by L2 normalization.
    graph.node.extend([
        helper.make_node("Gather", ["last_hidden_state", "granite_cls"], ["granite_cls_vector"], axis=1),
        helper.make_node("Mul", ["granite_cls_vector", "granite_cls_vector"], ["granite_squares"]),
        helper.make_node("ReduceSum", ["granite_squares", "granite_axis"], ["granite_sum"], keepdims=1),
        helper.make_node("Sqrt", ["granite_sum"], ["granite_norm"]),
        helper.make_node("Max", ["granite_norm", "granite_epsilon"], ["granite_safe_norm"]),
        helper.make_node("Div", ["granite_cls_vector", "granite_safe_norm"], ["sentence_embedding"]),
    ])
    del graph.output[:]
    graph.output.extend([helper.make_tensor_value_info("sentence_embedding", TensorProto.FLOAT, [1, DIMENSIONS])])
    keep_used_nodes(graph)
    model = fold_static_shapes(model)
    onnx.checker.check_model(model)
    onnx.save(model, destination)


def prepare_cases(tokenizer_path, destination):
    tokenizer = Tokenizer.from_file(str(tokenizer_path))
    tokenizer.enable_truncation(max_length=SEQUENCE)
    tokenizer.enable_padding(length=SEQUENCE, pad_id=tokenizer.token_to_id(PAD_TOKEN), pad_token=PAD_TOKEN)
    cases = encode_cases(lambda text, _: tokenizer.encode(text))
    destination.write_text(json.dumps(cases, ensure_ascii=False), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    model, tokenizer = args.source / "model.onnx", args.source / "tokenizer.json"
    for path, digest in [(model, MODEL_SHA), (tokenizer, TOKENIZER_SHA)]:
        if sha256(path) != digest:
            raise ValueError(f"El archivo oficial no coincide con su SHA-256: {path.name}")
    args.destination.mkdir(parents=True, exist_ok=True)
    graph = args.destination / "granite-static-128.onnx"
    prepare_graph(model, graph)
    prepare_cases(tokenizer, args.destination / "synthetic-cases.json")
    print(json.dumps({"static_graph_sha256": sha256(graph), "shape": [1, SEQUENCE], "dimensions": DIMENSIONS}))


if __name__ == "__main__":
    main()
