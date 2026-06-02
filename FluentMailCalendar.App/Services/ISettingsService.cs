using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public interface ISettingsService
{
    AppTheme Theme { get; set; }
    bool BlockRemoteImages { get; set; }
    bool ConfirmDestructiveActions { get; set; }
}
