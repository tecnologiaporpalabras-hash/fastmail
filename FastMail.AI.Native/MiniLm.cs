using System.Diagnostics;
using System.Text.Json;
using Microsoft.ML.OnnxRuntime;
using Microsoft.ML.Tokenizers;

namespace FastMail.AI.Native;

internal sealed class MiniLm : IDisposable
{
    public const int Dimensions = 384;
    private const int SequenceLength = 128;
    private const int OutputZeroPoint = 34199;
    private const float OutputScale = 6.748073701601243e-06f;
    private readonly InferenceSession session;
    private readonly BertTokenizer tokenizer;

    public MiniLm(ModelFiles files, QnnRuntime runtime, string source, string profilePrefix)
    {
        tokenizer = BertTokenizer.Create(files.Vocabulary, new BertOptions
        {
            LowerCaseBeforeTokenization = true,
            RemoveNonSpacingMarks = true,
        });
        using var options = runtime.Options(profilePrefix);
        session = new InferenceSession(source, options);
        try
        {
            CheckTensor(session.InputMetadata["input_ids"], typeof(int), SequenceLength);
            CheckTensor(session.InputMetadata["attention_mask"], typeof(int), SequenceLength);
            CheckTensor(session.OutputMetadata["embeddings"], typeof(ushort), Dimensions);
        }
        catch
        {
            session.Dispose();
            throw;
        }
    }

    private static void CheckTensor(NodeMetadata tensor, Type elementType, int length)
    {
        if (tensor.ElementType != elementType || !tensor.Dimensions.SequenceEqual([1, length]))
            throw new InvalidDataException("La firma de los tensores no coincide con MiniLM-v2 W8A16.");
    }

    public float[] Embed(string text, out double inferenceMilliseconds)
    {
        var tokens = tokenizer.EncodeToIds(text, SequenceLength, true, out _, out _);
        var ids = new int[SequenceLength];
        var mask = new int[SequenceLength];
        for (var index = 0; index < tokens.Count; index++)
        {
            ids[index] = tokens[index];
            mask[index] = 1;
        }

        using var input = OrtValue.CreateTensorValueFromMemory(ids, [1L, SequenceLength]);
        using var attention = OrtValue.CreateTensorValueFromMemory(mask, [1L, SequenceLength]);
        using var options = new RunOptions();
        var start = Stopwatch.GetTimestamp();
        using var outputs = session.Run(options, new Dictionary<string, OrtValue>
        {
            ["input_ids"] = input,
            ["attention_mask"] = attention,
        }, ["embeddings"]);
        inferenceMilliseconds = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        var quantized = outputs.Single().GetTensorDataAsSpan<ushort>();
        var embedding = new float[Dimensions];
        for (var index = 0; index < Dimensions; index++)
            embedding[index] = (quantized[index] - OutputZeroPoint) * OutputScale;
        return embedding;
    }

    public (string File, int Kernels) VerifyProfile()
    {
        var path = session.EndProfiling();
        return (Path.GetFullPath(path), ReadProfile(path));
    }

    internal static int ReadProfile(string path)
    {
        using var file = File.OpenRead(path);
        using var profile = JsonDocument.Parse(file);
        var kernels = 0;
        foreach (var item in profile.RootElement.EnumerateArray())
        {
            if (item.GetProperty("cat").GetString() != "Node"
                || !item.GetProperty("name").GetString()!.EndsWith("_kernel_time", StringComparison.Ordinal))
                continue;
            if (!item.TryGetProperty("args", out var args)
                || !args.TryGetProperty("provider", out var provider)
                || provider.GetString() != QnnRuntime.Provider)
                throw new InvalidDataException("El perfil contiene una operación de inferencia sin atribución a QNN.");
            kernels++;
        }
        if (kernels == 0)
            throw new InvalidDataException("El perfil no contiene operaciones ejecutadas por QNN.");
        return kernels;
    }

    public void Dispose() => session.Dispose();
}
