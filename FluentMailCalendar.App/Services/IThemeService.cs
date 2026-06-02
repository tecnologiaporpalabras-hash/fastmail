using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;

namespace FluentMailCalendar.Services;

public interface IThemeService
{
    AppTheme CurrentTheme { get; }
    void ApplyTheme(AppTheme theme);
    ElementTheme ToElementTheme(AppTheme theme);
}
