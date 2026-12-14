using System.Runtime.InteropServices;
using System.Text.Json;
using FastMail.AI.Native;
using Microsoft.ML.OnnxRuntime;

try
{
    object result;
    switch (args)
    {
        case ["probe"] or ["probe", "--acquire"]:
            var runtime = await QnnRuntime.OpenAsync(args.Length == 2);
            result = new
            {
                status = "device-ready",
                policy = QnnRuntime.Policy,
                provider = QnnRuntime.Provider,
                backend = QnnRuntime.Backend,
                architecture = RuntimeInformation.ProcessArchitecture.ToString(),
                windows = Environment.OSVersion.Version.ToString(),
                providerVersion = runtime.ProviderVersion,
                runtimeVersion = runtime.RuntimeVersion,
                runtime.VendorId,
                runtime.DeviceId,
            };
            break;
        case ["benchmark", var models, var output]:
            result = await Benchmark.RunAsync(models, output);
            break;
        case ["embed-stdio", var models, var output]:
            await EmbeddingPipe.RunAsync(models, output);
            return 0;
        case ["granite-stdio", var models, var output]:
            await EmbeddingPipe.RunGraniteAsync(models, output);
            return 0;
        case ["e5-eval", var model, var cases, var output]:
            result = await E5Probe.RunAsync(model, cases, output, false);
            break;
        case ["e5-eval", var model, var cases, var output, "--fp32"]:
            result = await E5Probe.RunAsync(model, cases, output, true);
            break;
        case ["granite-eval", var model, var cases, var output]:
            result = await E5Probe.RunAsync(model, cases, output, false, "granite-97m-r2");
            break;
        case ["minilm-eval", var models, var cases, var output]:
            result = await E5Probe.MiniLmBaselineAsync(models, cases, output);
            break;
        case ["negative-test"]:
            var qnn = await QnnRuntime.OpenAsync(false);
            using (var options = qnn.Options())
            {
                // ONNX opset 17 con NonZero(float[4]) y salida dinámica int64[1, count].
                var model = Convert.FromBase64String("CAgSCEZhc3RNYWlsOlwKGAoEZGF0YRIHaW5kaWNlcyIHTm9uWmVybxIMcW5uX25lZ2F0aXZlWhIKBGRhdGESCgoICAESBAoCCARiHgoHaW5kaWNlcxITChEIBxINCgIIAQoHEgVjb3VudEICEBE=");
                try
                {
                    using var session = new InferenceSession(model, options);
                    throw new InvalidOperationException("La sesión de prueba aceptó un modelo incompatible previsto para el rechazo.");
                }
                catch (OnnxRuntimeException error) when (error.Message.Contains("fallback", StringComparison.OrdinalIgnoreCase))
                {
                    result = new { status = "rejected", policy = QnnRuntime.Policy, diagnostic = error.Message };
                }
            }
            break;
        default:
            Console.Error.WriteLine("FastMail.AI.Native probe [--acquire] | benchmark <modelos> <informes> | embed-stdio <modelos> <diagnósticos> | granite-stdio <modelo> <diagnósticos> | e5-eval <onnx> <corpus> <informes> [--fp32] | granite-eval <onnx> <corpus> <informes> | minilm-eval <modelos> <corpus> <informes> | negative-test");
            return 2;
    }

    Console.WriteLine(JsonSerializer.Serialize(result, new JsonSerializerOptions { WriteIndented = true }));
    return 0;
}
catch (Exception error)
{
    Console.Error.WriteLine(error.Message);
    return 1;
}
