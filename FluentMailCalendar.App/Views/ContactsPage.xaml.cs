using FluentMailCalendar.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Views;

public sealed partial class ContactsPage : Page
{
    public ContactsViewModel ViewModel { get; }

    public ContactsPage()
    {
        ViewModel = App.GetService<ContactsViewModel>();
        InitializeComponent();
    }

    private void Page_Loaded(object sender, RoutedEventArgs e)
    {
        if (!ViewModel.LoadCommand.IsRunning && ViewModel.Contacts.Count == 0)
        {
            ViewModel.LoadCommand.Execute(null);
        }
    }
}
