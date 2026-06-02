using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public sealed class MockGraphCalendarService : IGraphCalendarService
{
    private readonly List<CalendarEvent> events = [.. MockDataStore.Events];

    public async Task<IReadOnlyList<Calendar>> GetCalendarsAsync(Guid accountId, CancellationToken cancellationToken)
    {
        await Task.Delay(120, cancellationToken);
        return MockDataStore.Calendars.Where(calendar => calendar.AccountId == accountId).ToList();
    }

    public async Task<IReadOnlyList<CalendarEvent>> GetEventsAsync(DateTimeOffset rangeStart, DateTimeOffset rangeEnd, CancellationToken cancellationToken)
    {
        await Task.Delay(180, cancellationToken);
        return events
            .Where(calendarEvent => calendarEvent.StartsAt < rangeEnd && calendarEvent.EndsAt > rangeStart)
            .OrderBy(calendarEvent => calendarEvent.StartsAt)
            .ToList();
    }

    public async Task<CalendarEvent> SaveEventAsync(CalendarEvent calendarEvent, CancellationToken cancellationToken)
    {
        await Task.Delay(160, cancellationToken);
        var existing = events.FindIndex(item => item.Id == calendarEvent.Id);

        if (existing >= 0)
        {
            events[existing] = calendarEvent;
        }
        else
        {
            events.Add(calendarEvent);
        }

        return calendarEvent;
    }

    public async Task DeleteEventAsync(Guid eventId, CancellationToken cancellationToken)
    {
        await Task.Delay(120, cancellationToken);
        events.RemoveAll(calendarEvent => calendarEvent.Id == eventId);
    }
}
