using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;

namespace FluentMailCalendar.Services;

public sealed class ThemeService(ISettingsService settingsService) : IThemeService
{
    public AppTheme CurrentTheme => settingsService.Theme;

    public void ApplyTheme(AppTheme theme)
    {
        settingsService.Theme = theme;

        if (App.Window.Content is FrameworkElement root)
        {
            root.RequestedTheme = ToElementTheme(theme);
        }
    }

    public ElementTheme ToElementTheme(AppTheme theme) =>
        theme switch
        {
            AppTheme.Light => ElementTheme.Light,
            AppTheme.Dark => ElementTheme.Dark,
            _ => ElementTheme.Default
        };
}
