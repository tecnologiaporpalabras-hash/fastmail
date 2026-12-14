using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace FastMail.AI.Native;

internal static class Benchmark
{
    public static async Task<object> RunAsync(string modelDirectory, string outputDirectory)
    {
        const int repeats = 4;
        var files = ModelFiles.Verify(modelDirectory);
        var output = Directory.CreateDirectory(outputDirectory).FullName;
        var corpus = JsonSerializer.Deserialize<Example[]>(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "benchmark-corpus.json")))
            ?? throw new InvalidDataException("No se pudo leer el conjunto sintético.");
        var runtime = await QnnRuntime.OpenAsync(false);
        var key = $"{ModelFiles.ModelHash}|{runtime.RuntimeVersion}|{runtime.ProviderVersion}|{runtime.VendorId}|{runtime.DeviceId}|{runtime.DriverIdentity}|{Environment.OSVersion.Version}|htp";
        var cacheId = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(key)))[..24];
        var cache = Path.Combine(output, $"minilm-{cacheId}.onnx");
        var cacheAllowed = runtime.DriverIdentity.Length > 0 && runtime.ProviderVersion != "desconocida";
        var useCache = cacheAllowed && File.Exists(cache) && File.Exists($"{cache}.sha256")
            && File.ReadAllText($"{cache}.sha256") == HashFile(cache);
        var runId = Guid.NewGuid().ToString("N");
        var generated = useCache ? null : Path.Combine(output, $"minilm-{runId}.tmp.onnx");
        var prefix = Path.Combine(output, $"ort-{runId}");
        using var process = Process.GetCurrentProcess();
        var beforeCpu = process.TotalProcessorTime;
        var start = Stopwatch.GetTimestamp();
        try
        {
            var source = useCache ? cache : files.Model;
            if (generated is not null)
            {
                runtime.Compile(files.Model, generated);
                source = generated;
            }
            var compileMilliseconds = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
            var loadStart = Stopwatch.GetTimestamp();
            using var model = new MiniLm(files, runtime, source, prefix);
            var sessionMilliseconds = Stopwatch.GetElapsedTime(loadStart).TotalMilliseconds;
            var prototypes = corpus.Where(item => item.Template).GroupBy(item => item.Language)
                .ToDictionary(group => group.Key, group => group.Select(item => (item.Category, Vector: model.Embed(item.Text, out _))).ToArray());
            var examples = corpus.Where(item => !item.Template).ToArray();
            var scores = new List<(string Language, bool Correct)>();
            var latencies = new List<double>();
            var inferenceStart = Stopwatch.GetTimestamp();
            for (var attempt = 0; attempt < repeats; attempt++)
            {
                foreach (var example in examples)
                {
                    var vector = model.Embed(example.Text, out var elapsed);
                    latencies.Add(elapsed);
                    if (attempt == 0)
                    {
                        var best = prototypes[example.Language].MaxBy(prototype => Cosine(vector, prototype.Vector));
                        scores.Add((example.Language, best.Category == example.Category));
                    }
                }
            }
            var elapsedSeconds = Stopwatch.GetElapsedTime(inferenceStart).TotalSeconds;
            var (trace, count) = model.VerifyProfile();
            if (count < latencies.Count + corpus.Count(item => item.Template))
                throw new InvalidDataException("El perfil no cubre todas las inferencias del benchmark.");

            var saved = generated is not null && cacheAllowed;
            if (saved)
            {
                var fingerprint = HashFile(generated!);
                File.Move(generated!, cache, overwrite: true);
                File.WriteAllText($"{cache}.sha256", fingerprint);
            }

            latencies.Sort();
            process.Refresh();
            return new
            {
                status = "verified",
                policy = QnnRuntime.Policy,
                provider = QnnRuntime.Provider,
                backend = QnnRuntime.Backend,
                deviceType = "NPU",
                architecture = RuntimeInformation.ProcessArchitecture.ToString(),
                windows = Environment.OSVersion.Version.ToString(),
                providerVersion = runtime.ProviderVersion,
                runtimeVersion = runtime.RuntimeVersion,
                runtime.VendorId,
                runtime.DeviceId,
                driver = runtime.DriverIdentity,
                model = "MiniLM-v2 W8A16",
                modelRelease = ModelFiles.Version,
                dimensions = MiniLm.Dimensions,
                compiledCacheUsed = useCache,
                compiledCacheSaved = saved,
                compileMilliseconds = useCache ? 0 : compileMilliseconds,
                sessionMilliseconds,
                embeddings = latencies.Count,
                embeddingMsP50 = Percentile(latencies, 0.50),
                embeddingMsP95 = Percentile(latencies, 0.95),
                messagesPerSecond = latencies.Count / elapsedSeconds,
                cpuTimeMilliseconds = (process.TotalProcessorTime - beforeCpu).TotalMilliseconds,
                peakWorkingSetBytes = process.PeakWorkingSet64,
                quality = scores.GroupBy(row => row.Language)
                    .Select(group => new { language = group.Key, correct = group.Count(row => row.Correct), total = group.Count() }),
                qnnKernelEvents = count,
                trace,
            };
        }
        finally
        {
            if (generated is not null && File.Exists(generated))
                File.Delete(generated);
        }
    }

    private static double Percentile(List<double> ordered, double fraction) => ordered[(int)Math.Ceiling(ordered.Count * fraction) - 1];

    private static string HashFile(string path)
    {
        using var file = File.OpenRead(path);
        return Convert.ToHexString(SHA256.HashData(file));
    }

    private static double Cosine(float[] left, float[] right)
    {
        double dot = 0, leftSquared = 0, rightSquared = 0;
        for (var index = 0; index < left.Length; index++)
        {
            dot += left[index] * right[index];
            leftSquared += left[index] * left[index];
            rightSquared += right[index] * right[index];
        }
        var norm = Math.Sqrt(leftSquared * rightSquared);
        if (norm == 0 || !double.IsFinite(norm))
            throw new InvalidDataException("MiniLM devolvió un vector vacío o no válido.");
        return dot / norm;
    }

    private sealed record Example(string Language, string Category, string Text, bool Template = false);
}
