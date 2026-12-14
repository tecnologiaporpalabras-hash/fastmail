using System.Diagnostics;
using System.Text.Json;
using Microsoft.ML.OnnxRuntime;

namespace FastMail.AI.Native;

internal static class E5Probe
{
    private const int Sequence = 128;
    private const int Dimensions = 384;

    public static async Task<object> RunAsync(
        string model, string casesPath, string outputDirectory, bool forceFloat32,
        string name = "multilingual-e5-small")
    {
        var trials = JsonSerializer.Deserialize<Trial[]>(File.ReadAllText(casesPath))
            ?? throw new InvalidDataException("Faltan los casos sintéticos.");
        if (trials.Length < 2 || trials.Any(trial => trial.Ids.Length != Sequence || trial.Mask.Length != Sequence))
            throw new InvalidDataException("El corpus debe usar IDs y máscaras de 128 posiciones.");
        var output = Directory.CreateDirectory(outputDirectory).FullName;
        var qnn = await QnnRuntime.OpenAsync(false);
        using var options = qnn.Options(Path.Combine(output, $"{name}-{Guid.NewGuid():N}"), forceFloat32);
        options.GraphOptimizationLevel = GraphOptimizationLevel.ORT_ENABLE_BASIC;
        options.AddFreeDimensionOverrideByName("batch_size", 1);
        options.AddFreeDimensionOverrideByName("sequence_length", Sequence);
        var start = Stopwatch.GetTimestamp();
        using var session = new InferenceSession(model, options);
        var sessionMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        var vectors = new List<float[]>();
        var capture = new List<double>();
        foreach (var trial in trials)
        {
            using var ids = Tensor(session.InputMetadata["input_ids"], trial.Ids);
            using var mask = Tensor(session.InputMetadata["attention_mask"], trial.Mask);
            using var run = new RunOptions();
            var before = Stopwatch.GetTimestamp();
            using var results = session.Run(run, new Dictionary<string, OrtValue>
            {
                ["input_ids"] = ids,
                ["attention_mask"] = mask,
            }, session.OutputNames);
            capture.Add(Stopwatch.GetElapsedTime(before).TotalMilliseconds);
            var values = results.Single().GetTensorDataAsSpan<float>().ToArray();
            var norm = values.Sum(value => value * value);
            if (values.Length != Dimensions || !float.IsFinite(norm) || Math.Abs(norm - 1) > 0.02)
                throw new InvalidDataException("El modelo debe devolver directamente un vector normalizado de 384 dimensiones.");
            vectors.Add(values);
        }
        var path = session.EndProfiling();
        var kernels = MiniLm.ReadProfile(path);
        if (kernels < trials.Length)
            throw new InvalidDataException("El perfil no cubre todas las inferencias.");
        capture.Sort();
        return new { status = "verified", model = name, policy = QnnRuntime.Policy, provider = QnnRuntime.Provider,
            backend = QnnRuntime.Backend, htpFp16Allowed = !forceFloat32, runtime = qnn.RuntimeVersion, providerVersion = qnn.ProviderVersion, sessionMs,
            inferences = trials.Length, latencyP50 = capture[(capture.Count - 1) / 2], kernels, path, rankings = Rank(trials, vectors) };
    }

    public static async Task<object> MiniLmBaselineAsync(string modelDirectory, string casesPath, string outputDirectory)
    {
        var trials = JsonSerializer.Deserialize<Trial[]>(File.ReadAllText(casesPath))
            ?? throw new InvalidDataException("Faltan los casos sintéticos.");
        var files = ModelFiles.Verify(modelDirectory);
        var output = Directory.CreateDirectory(outputDirectory).FullName;
        var qnn = await QnnRuntime.OpenAsync(false);
        var start = Stopwatch.GetTimestamp();
        using var mini = new MiniLm(files, qnn, files.Model, Path.Combine(output, $"minilm-e5-{Guid.NewGuid():N}"));
        var sessionMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        var vectors = new List<float[]>();
        var capture = new List<double>();
        foreach (var trial in trials)
        {
            var vector = mini.Embed(trial.Text, out var elapsed);
            var norm = MathF.Sqrt(vector.Sum(value => value * value));
            if (!float.IsFinite(norm) || norm <= 0)
                throw new InvalidDataException("MiniLM devolvió un vector no válido.");
            vectors.Add(vector.Select(value => value / norm).ToArray());
            capture.Add(elapsed);
        }
        var (path, kernels) = mini.VerifyProfile();
        if (kernels < trials.Length)
            throw new InvalidDataException("El perfil no cubre todas las inferencias.");
        capture.Sort();
        return new { status = "verified", model = "minilm-v2", policy = QnnRuntime.Policy, provider = QnnRuntime.Provider,
            backend = QnnRuntime.Backend, runtime = qnn.RuntimeVersion, providerVersion = qnn.ProviderVersion, sessionMs,
            inferences = trials.Length, latencyP50 = capture[(capture.Count - 1) / 2], kernels, path, rankings = Rank(trials, vectors) };
    }

    private static object Rank(Trial[] trials, IReadOnlyList<float[]> vectors) =>
        trials.Select((item, index) => (item, index))
            .Where(item => item.item.Query)
            .Select(query =>
            {
                var candidates = trials.Select((item, index) => (item, index)).Where(item => !item.item.Query)
                    .Select(item => (item.item, Score: vectors[item.index].Zip(vectors[query.index], (a, b) => a * b).Sum()))
                    .OrderByDescending(item => item.Score).ToArray();
                var expected = candidates.Single(item => item.item.Id == query.item.Expected);
                var bestOther = candidates.First(item => item.item.Id != query.item.Expected);
                return new { query.item.Id, query.item.Language, crossLanguage = query.item.Language != expected.item.Language,
                    top = candidates[0].item.Id, expected = query.item.Expected, correct = candidates[0].item.Id == query.item.Expected,
                    expectedRank = Array.IndexOf(candidates, expected) + 1, expectedScore = expected.Score, bestOtherScore = bestOther.Score };
            }).ToArray();

    private static OrtValue Tensor(NodeMetadata input, long[] values)
    {
        long[] shape = [1L, Sequence];
        if (input.ElementType == typeof(int))
            return OrtValue.CreateTensorValueFromMemory(values.Select(value => checked((int)value)).ToArray(), shape);
        if (input.ElementType == typeof(float))
            return OrtValue.CreateTensorValueFromMemory(values.Select(value => (float)value).ToArray(), shape);
        return OrtValue.CreateTensorValueFromMemory(values, shape);
    }

    private sealed record Trial(string Id, string Language, bool Query, string? Expected, string Text, long[] Ids, long[] Mask);
}
