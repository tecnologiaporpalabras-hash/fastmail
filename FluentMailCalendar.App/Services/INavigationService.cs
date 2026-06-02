using FluentMailCalendar.Models;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Services;

public interface INavigationService
{
    AppSection CurrentSection { get; }
    void Initialize(Frame frame);
    bool NavigateTo(AppSection section);
}
