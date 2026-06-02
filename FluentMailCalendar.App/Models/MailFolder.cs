namespace FluentMailCalendar.Models;

public sealed class MailFolder
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid AccountId { get; set; }
    public string ProviderId { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string IconGlyph { get; set; } = "\uE715";
    public int UnreadCount { get; set; }
    public int SortOrder { get; set; }
    public bool IsFavorite { get; set; }

    public Account? Account { get; set; }
    public ICollection<MailMessage> Messages { get; set; } = new List<MailMessage>();
}
