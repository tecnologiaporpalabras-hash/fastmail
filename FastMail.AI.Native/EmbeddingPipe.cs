using System.Text;
using System.Text.Json;

namespace FastMail.AI.Native;

internal static class EmbeddingPipe
{
    public static async Task RunAsync(string directory, string diagnostics)
    {
        var files = ModelFiles.Verify(directory);
        var qnn = await QnnRuntime.OpenAsync(false);
        var path = Directory.CreateDirectory(diagnostics).FullName;
        using var model = new MiniLm(files, qnn, files.Model, Path.Combine(path, $"verify-{Guid.NewGuid():N}"));
        model.Embed("Synthetic model verification", out _);
        var (trace, _) = model.VerifyProfile();
        File.Delete(trace);
        await RunLoopAsync("qnn-minilm-w8a16-0.68.0", MiniLm.Dimensions,
            (string text) => text is not null && text.Length <= 2400,
            text => model.Embed(text, out _));
    }

    public static async Task RunGraniteAsync(string directory, string diagnostics)
    {
        var qnn = await QnnRuntime.OpenAsync(false);
        var path = Directory.CreateDirectory(diagnostics).FullName;
        using var model = new Granite(directory, qnn, Path.Combine(path, $"verify-granite-{Guid.NewGuid():N}"));
        // Verifica el proveedor antes de aceptar datos del buzón.
        var ids = new int[128];
        Array.Fill(ids, 179935);
        ids[0] = 179934;
        ids[1] = 179938;
        var mask = new int[128];
        mask[0] = mask[1] = 1;
        model.Embed(new Granite.Tokens(ids, mask));
        model.VerifyProfile();
        await RunLoopAsync(Granite.Id, Granite.Dimensions, (Granite.Tokens tokens) => tokens?.IsValid() == true,
            model.Embed);
    }

    private static async Task RunLoopAsync<T>(string model, int dimensions, Func<T, bool> valid, Func<T, float[]> embed)
    {
        Console.InputEncoding = new UTF8Encoding(false);
        Console.OutputEncoding = new UTF8Encoding(false);
        await WriteAsync(new { model, policy = QnnRuntime.Policy, dimensions });
        while (await Console.In.ReadLineAsync() is { } line)
        {
            try
            {
                if (line.Length > 256_000)
                    throw new InvalidDataException();
                var inputs = JsonSerializer.Deserialize<T[]>(line, JsonSerializerOptions.Web);
                if (inputs is not { Length: > 0 and <= 24 } || !inputs.All(valid))
                    throw new InvalidDataException();
                var vectors = inputs.Select(embed).ToArray();
                await WriteAsync(new { vectors });
            }
            catch (Exception error) when (error is JsonException or InvalidDataException
                or Microsoft.ML.OnnxRuntime.OnnxRuntimeException)
            {
                // El error no lleva texto, tokens ni vectores del correo.
                await WriteAsync(new { error = "La sesión NPU no pudo procesar el lote." });
                return;
            }
        }
    }

    private static async Task WriteAsync(object value)
    {
        await Console.Out.WriteLineAsync(JsonSerializer.Serialize(value));
        await Console.Out.FlushAsync();
    }
}
