namespace FluentMailCalendar.Models;

public sealed class MailMessage
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid AccountId { get; set; }
    public Guid FolderId { get; set; }
    public string ProviderId { get; set; } = string.Empty;
    public string SenderName { get; set; } = string.Empty;
    public string SenderAddress { get; set; } = string.Empty;
    public string Subject { get; set; } = string.Empty;
    public string Preview { get; set; } = string.Empty;
    public string BodyText { get; set; } = string.Empty;
    public string BodyHtml { get; set; } = string.Empty;
    public DateTimeOffset ReceivedAt { get; set; }
    public bool IsRead { get; set; }
    public bool HasAttachments { get; set; }
    public bool IsFlagged { get; set; }
    public MailImportance Importance { get; set; } = MailImportance.Normal;
    public string Category { get; set; } = string.Empty;
    public string SafeBody => string.IsNullOrWhiteSpace(BodyText) ? Preview : BodyText;

    public Account? Account { get; set; }
    public MailFolder? Folder { get; set; }
    public ICollection<MailAttachment> Attachments { get; set; } = new List<MailAttachment>();
}
