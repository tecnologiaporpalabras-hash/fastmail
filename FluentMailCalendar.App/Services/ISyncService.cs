namespace FluentMailCalendar.Services;

public interface ISyncService
{
    Task SyncMailAsync(Guid accountId, CancellationToken cancellationToken);
    Task SyncCalendarAsync(Guid accountId, CancellationToken cancellationToken);
}
