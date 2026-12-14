using System.Runtime.InteropServices;
using System.Security;
using Microsoft.ML.OnnxRuntime;
using Microsoft.Win32;
using Microsoft.Windows.AI.MachineLearning;

namespace FastMail.AI.Native;

internal sealed class QnnRuntime(OrtEnv environment, OrtEpDevice device, string providerVersion)
{
    public const string Policy = "NpuOnly";
    public const string Provider = "QNNExecutionProvider";
    public const string Backend = "htp";

    public string ProviderVersion => providerVersion;
    public string RuntimeVersion => environment.GetVersionString();
    public uint VendorId => device.HardwareDevice.VendorId;
    public uint DeviceId => device.HardwareDevice.DeviceId;
    public string DriverIdentity { get; } = ReadDriverIdentity();

    public static async Task<QnnRuntime> OpenAsync(bool acquire)
    {
        if (RuntimeInformation.ProcessArchitecture != Architecture.Arm64
            || !OperatingSystem.IsWindowsVersionAtLeast(10, 0, 26100))
            throw new PlatformNotSupportedException("NpuOnly necesita Windows 11 24H2 o posterior y un proceso ARM64 nativo.");

        var environment = OrtEnv.Instance();
        environment.DisableTelemetryEvents();
        var catalog = ExecutionProviderCatalog.GetDefault().FindAllProviders();
        Console.Error.WriteLine(string.Join(", ", catalog.Select(provider => $"{provider.Name}: {provider.ReadyState}")));
        var qnn = catalog.FirstOrDefault(provider => provider.Name == Provider)
            ?? throw new PlatformNotSupportedException("Windows ML no ofrece QNN para el hardware y el controlador presentes.");
        if (qnn.ReadyState == ExecutionProviderReadyState.NotPresent && !acquire)
            throw new InvalidOperationException("QNN necesita instalarse. Ejecuta probe --acquire para autorizar la descarga de Windows ML.");

        var ready = await qnn.EnsureReadyAsync();
        if (ready.Status != ExecutionProviderReadyResultState.Success || !qnn.TryRegister())
            throw new InvalidOperationException($"Windows ML no pudo registrar QNN ({ready.Status}). {ready.DiagnosticText} {ready.ExtendedError?.Message}");

        var devices = environment.GetEpDevices();
        Console.Error.WriteLine(string.Join(", ", devices.Select(item => $"{item.EpName}: {item.HardwareDevice.Type}")));
        var npu = devices.FirstOrDefault(item => item.EpName == Provider
            && item.HardwareDevice.Type == OrtHardwareDeviceType.NPU)
            ?? throw new PlatformNotSupportedException("El QNN instalado no ofrece un dispositivo NPU.");
        var version = qnn.PackageId?.Version;
        var packageVersion = version is { } v ? $"{v.Major}.{v.Minor}.{v.Build}.{v.Revision}" : "desconocida";
        return new QnnRuntime(environment, npu, packageVersion);
    }

    public SessionOptions Options(string? tracePrefix = null, bool forceFloat32 = false)
    {
        var options = new SessionOptions();
        try
        {
            options.AddSessionConfigEntry("session.disable_cpu_ep_fallback", "1");
            var providerOptions = new Dictionary<string, string>
            {
                ["backend_type"] = Backend,
                ["offload_graph_io_quantization"] = "0",
            };
            if (forceFloat32)
                providerOptions["enable_htp_fp16_precision"] = "0";
            options.AppendExecutionProvider(environment, [device], providerOptions);
            if (tracePrefix is not null)
            {
                options.ProfileOutputPathPrefix = tracePrefix;
                options.EnableProfiling = true;
            }
            return options;
        }
        catch
        {
            options.Dispose();
            throw;
        }
    }

    public void Compile(string source, string destination)
    {
        using var session = Options();
        using var compiler = new OrtModelCompilationOptions(session);
        compiler.SetInputModelPath(source);
        compiler.SetOutputModelPath(destination);
        compiler.SetGraphOptimizationLevel(GraphOptimizationLevel.ORT_ENABLE_ALL);
        compiler.SetEpContextEmbedMode(true);
        compiler.CompileModel();
    }

    private static string ReadDriverIdentity()
    {
        try
        {
            using var drivers = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{f01a9d53-3ff6-48d2-9f97-c8a7004be10c}");
            if (drivers is null)
                return "";
            var matches = new List<string>();
            foreach (var name in drivers.GetSubKeyNames().Where(name => name.Length == 4 && name.All(char.IsAsciiDigit)))
            {
                using var driver = drivers.OpenSubKey(name);
                if (driver?.GetValue("ProviderName") is string provider
                    && provider.Contains("Qualcomm", StringComparison.OrdinalIgnoreCase)
                    && driver.GetValue("DriverVersion") is string version)
                {
                    matches.Add($"{version} {driver.GetValue("MatchingDeviceId")} {driver.GetValue("InfPath")}");
                }
            }
            return string.Join(" | ", matches.Order(StringComparer.Ordinal));
        }
        catch (Exception error) when (error is SecurityException or UnauthorizedAccessException)
        {
            Console.Error.WriteLine("No se pudo identificar el controlador. Se desactiva la caché compilada.");
            return "";
        }
    }
}
