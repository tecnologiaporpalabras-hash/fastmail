namespace FluentMailCalendar.Services;

public interface IErrorService
{
    event EventHandler<string>? ErrorRaised;
    void Handle(Exception exception, string friendlyMessage);
}
