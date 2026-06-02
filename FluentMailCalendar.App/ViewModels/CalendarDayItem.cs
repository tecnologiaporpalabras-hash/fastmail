using FluentMailCalendar.Models;

namespace FluentMailCalendar.ViewModels;

public sealed class CalendarDayItem
{
    public DateTimeOffset Date { get; init; }
    public string DayNumber => Date.Day.ToString();
    public bool IsToday => Date.Date == DateTimeOffset.Now.Date;
    public bool IsInCurrentMonth { get; init; }
    public IReadOnlyList<CalendarEvent> Events { get; init; } = [];
}
