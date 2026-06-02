using FluentMailCalendar.Models;
using FluentMailCalendar.Views;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Services;

public sealed class NavigationService : INavigationService
{
    private Frame? frame;

    public AppSection CurrentSection { get; private set; } = AppSection.Mail;

    public void Initialize(Frame frame) => this.frame = frame;

    public bool NavigateTo(AppSection section)
    {
        if (frame is null)
        {
            return false;
        }

        var pageType = section switch
        {
            AppSection.Mail => typeof(MailPage),
            AppSection.Calendar => typeof(CalendarPage),
            AppSection.Contacts => typeof(ContactsPage),
            AppSection.Tasks => typeof(TasksPage),
            AppSection.Settings => typeof(SettingsPage),
            _ => typeof(MailPage)
        };

        if (frame.CurrentSourcePageType == pageType)
        {
            return true;
        }

        CurrentSection = section;
        return frame.Navigate(pageType);
    }
}
