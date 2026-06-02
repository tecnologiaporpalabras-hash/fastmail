namespace FluentMailCalendar.Services;

public sealed class MockSyncService : ISyncService
{
    public Task SyncMailAsync(Guid accountId, CancellationToken cancellationToken) =>
        Task.Delay(300, cancellationToken);

    public Task SyncCalendarAsync(Guid accountId, CancellationToken cancellationToken) =>
        Task.Delay(300, cancellationToken);
}
