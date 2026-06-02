namespace FluentMailCalendar.Models;

public sealed class CalendarEvent
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid AccountId { get; set; }
    public Guid CalendarId { get; set; }
    public string ProviderId { get; set; } = string.Empty;
    public string Title { get; set; } = string.Empty;
    public string Description { get; set; } = string.Empty;
    public string Location { get; set; } = string.Empty;
    public DateTimeOffset StartsAt { get; set; }
    public DateTimeOffset EndsAt { get; set; }
    public bool IsAllDay { get; set; }
    public bool HasReminder { get; set; }
    public int ReminderMinutesBeforeStart { get; set; } = 15;
    public string Attendees { get; set; } = string.Empty;
    public string OnlineMeetingUrl { get; set; } = string.Empty;
    public EventRecurrenceKind RecurrenceKind { get; set; }
    public string RecurrenceRule { get; set; } = string.Empty;

    public Calendar? Calendar { get; set; }
}
