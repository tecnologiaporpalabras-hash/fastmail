using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public interface IGraphCalendarService
{
    Task<IReadOnlyList<Calendar>> GetCalendarsAsync(Guid accountId, CancellationToken cancellationToken);
    Task<IReadOnlyList<CalendarEvent>> GetEventsAsync(DateTimeOffset rangeStart, DateTimeOffset rangeEnd, CancellationToken cancellationToken);
    Task<CalendarEvent> SaveEventAsync(CalendarEvent calendarEvent, CancellationToken cancellationToken);
    Task DeleteEventAsync(Guid eventId, CancellationToken cancellationToken);
}
