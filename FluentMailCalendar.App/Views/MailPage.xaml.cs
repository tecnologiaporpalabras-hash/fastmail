using FluentMailCalendar.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Views;

public sealed partial class MailPage : Page
{
    public MailViewModel ViewModel { get; }

    public MailPage()
    {
        ViewModel = App.GetService<MailViewModel>();
        InitializeComponent();
        DataContext = ViewModel;
    }

    public bool HasComposeValidation => !string.IsNullOrWhiteSpace(ViewModel.Composer.ValidationMessage);

    public string DraftStatus => ViewModel.Composer.LastSavedAt is null
        ? "Borrador local"
        : $"Guardado a las {ViewModel.Composer.LastSavedAt.Value:HH:mm}";

    private void Page_Loaded(object sender, RoutedEventArgs e)
    {
        if (!ViewModel.LoadCommand.IsRunning && ViewModel.Accounts.Count == 0)
        {
            ViewModel.LoadCommand.Execute(null);
        }
    }
}
