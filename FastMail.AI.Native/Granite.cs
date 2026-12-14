using System.Security.Cryptography;
using Microsoft.ML.OnnxRuntime;

namespace FastMail.AI.Native;

internal sealed class Granite : IDisposable
{
    public const string Id = "qnn-granite-97m-r2-128-v1";
    public const int Dimensions = 384;
    private const int Sequence = 128;
    private const int VocabularySize = 180000;
    private readonly InferenceSession session;

    public sealed record Tokens(int[] Ids, int[] Mask)
    {
        public bool IsValid() => Ids is { Length: Sequence } && Mask is { Length: Sequence }
            && Ids.All(id => id is >= 0 and < VocabularySize)
            && Mask[0] == 1 && Mask.All(value => value is 0 or 1);
    }

    public Granite(string directory, QnnRuntime qnn, string profilePrefix)
    {
        var path = Verify(directory, "granite-static-128.onnx", "1C58F496EE1A473970C13404F7B88B39F2CE27CB93CC1D23128CAB397CD2C589");
        Verify(directory, "tokenizer.json", "4F2842D568E2724370AEC203652A42AC783C7937F8347A1A2CC7506D71F1582F");
        using var options = qnn.Options(profilePrefix);
        options.GraphOptimizationLevel = GraphOptimizationLevel.ORT_ENABLE_BASIC;
        session = new InferenceSession(path, options);
    }

    public float[] Embed(Tokens tokens)
    {
        using var ids = OrtValue.CreateTensorValueFromMemory(tokens.Ids, [1L, Sequence]);
        using var mask = OrtValue.CreateTensorValueFromMemory(Array.ConvertAll(tokens.Mask, value => (float)value), [1L, Sequence]);
        using var run = new RunOptions();
        using var results = session.Run(run, new Dictionary<string, OrtValue>
        {
            ["input_ids"] = ids,
            ["attention_mask"] = mask,
        }, ["sentence_embedding"]);
        var vector = results.Single().GetTensorDataAsSpan<float>().ToArray();
        var norm = vector.Sum(value => value * value);
        if (vector.Length != Dimensions || !float.IsFinite(norm) || Math.Abs(norm - 1) > 0.02)
            throw new InvalidDataException("Granite devolvió un vector inválido.");
        return vector;
    }

    public void VerifyProfile()
    {
        var path = session.EndProfiling();
        MiniLm.ReadProfile(path);
        File.Delete(path);
    }

    private static string Verify(string directory, string name, string hash)
    {
        var path = Path.GetFullPath(Path.Combine(directory, name));
        using var file = File.OpenRead(path);
        if (!string.Equals(Convert.ToHexString(SHA256.HashData(file)), hash, StringComparison.Ordinal))
            throw new InvalidDataException($"El SHA-256 de {name} no coincide con Granite 97M.");
        return path;
    }

    public void Dispose() => session.Dispose();
}
