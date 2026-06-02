namespace FluentMailCalendar.Models;

public sealed class MailAttachment
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid MailMessageId { get; set; }
    public string ProviderId { get; set; } = string.Empty;
    public string FileName { get; set; } = string.Empty;
    public string ContentType { get; set; } = string.Empty;
    public long SizeBytes { get; set; }
    public bool IsDownloaded { get; set; }
    public string? LocalPath { get; set; }

    public MailMessage? MailMessage { get; set; }
}
