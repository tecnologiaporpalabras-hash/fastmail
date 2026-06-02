namespace FluentMailCalendar.Models;

public sealed class SyncState
{
    public Guid Id { get; set; } = Guid.NewGuid();
    public Guid AccountId { get; set; }
    public string Scope { get; set; } = string.Empty;
    public string DeltaToken { get; set; } = string.Empty;
    public DateTimeOffset LastAttemptAt { get; set; }
    public DateTimeOffset? LastSuccessAt { get; set; }
    public string LastError { get; set; } = string.Empty;
}
