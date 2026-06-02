namespace FluentMailCalendar.Models;

public sealed class Account
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public string Provider { get; set; } = "Microsoft";
    public string DisplayName { get; set; } = string.Empty;
    public string EmailAddress { get; set; } = string.Empty;
    public string AvatarColor { get; set; } = "#0F6CBD";
    public DateTimeOffset CreatedAt { get; set; } = DateTimeOffset.UtcNow;
    public DateTimeOffset? LastSyncedAt { get; set; }

    public ICollection<MailFolder> MailFolders { get; set; } = new List<MailFolder>();
    public ICollection<Calendar> Calendars { get; set; } = new List<Calendar>();
}
