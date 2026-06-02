namespace FluentMailCalendar.Models;

public sealed class Calendar
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid AccountId { get; set; }
    public string ProviderId { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string Color { get; set; } = "#0F6CBD";
    public bool IsVisible { get; set; } = true;

    public Account? Account { get; set; }
    public ICollection<CalendarEvent> Events { get; set; } = new List<CalendarEvent>();
}
