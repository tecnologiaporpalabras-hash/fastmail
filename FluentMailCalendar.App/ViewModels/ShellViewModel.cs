using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class ShellViewModel : ObservableObject
{
    private readonly INavigationService navigationService;

    [ObservableProperty]
    private AppSection selectedSection = AppSection.Mail;

    [ObservableProperty]
    private string? errorMessage;

    [ObservableProperty]
    private bool isErrorOpen;

    public ShellViewModel(INavigationService navigationService, IErrorService errorService, IThemeService themeService)
    {
        this.navigationService = navigationService;
        errorService.ErrorRaised += (_, message) =>
        {
            ErrorMessage = message;
            IsErrorOpen = true;
        };
        themeService.ApplyTheme(themeService.CurrentTheme);
    }

    [RelayCommand]
    private void Navigate(AppSection section)
    {
        SelectedSection = section;
        navigationService.NavigateTo(section);
    }

    [RelayCommand]
    private void DismissError()
    {
        IsErrorOpen = false;
        ErrorMessage = null;
    }
}
