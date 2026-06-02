using Microsoft.Extensions.Logging;

namespace FluentMailCalendar.Services;

public sealed class ErrorService(ILogger<ErrorService> logger) : IErrorService
{
    public event EventHandler<string>? ErrorRaised;

    public void Handle(Exception exception, string friendlyMessage)
    {
        logger.LogError(exception, "{FriendlyMessage}", friendlyMessage);
        ErrorRaised?.Invoke(this, friendlyMessage);
    }
}
