using System.Security.Cryptography;

namespace FastMail.AI.Native;

internal sealed record ModelFiles(string Model, string Vocabulary)
{
    public const string Version = "0.68.0";
    public const string ModelHash = "6B7611561BEDE84D170A36B761E1568D1E2F5991047470185FB04C8BC0C2A11B";

    public static ModelFiles Verify(string directory)
    {
        var model = Check(directory, "minilm_v2.onnx", ModelHash);
        Check(directory, "minilm_v2.data", "F3B7CAF86FA75B16E77A4074979A7DC9779442260974FE546C30846E89A8C0DF");
        var vocabulary = Check(directory, "vocab.txt", "07ECED375CEC144D27C900241F3E339478DEC958F92FDDBC551F295C992038A3");
        return new ModelFiles(model, vocabulary);
    }

    private static string Check(string directory, string name, string expectedHash)
    {
        var path = Path.GetFullPath(Path.Combine(directory, name));
        using var file = File.OpenRead(path);
        if (Convert.ToHexString(SHA256.HashData(file)) != expectedHash)
            throw new InvalidDataException($"El SHA-256 de {name} no coincide con MiniLM-v2 {Version}.");
        return path;
    }
}
