using FluentMailCalendar.Models;
using FluentMailCalendar.Services;
using FluentMailCalendar.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Views;

public sealed partial class ShellPage : Page
{
    private readonly INavigationService navigationService;

    public ShellViewModel ViewModel { get; }

    public ShellPage()
    {
        ViewModel = App.GetService<ShellViewModel>();
        navigationService = App.GetService<INavigationService>();
        InitializeComponent();
    }

    private void RootNavigation_Loaded(object sender, RoutedEventArgs e)
    {
        navigationService.Initialize(ContentFrame);
        SelectNavigationItem(AppSection.Mail);
        ViewModel.NavigateCommand.Execute(AppSection.Mail);
    }

    private void RootNavigation_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItem is NavigationViewItem { Tag: string tag } &&
            Enum.TryParse<AppSection>(tag, out var section))
        {
            ViewModel.NavigateCommand.Execute(section);
        }
    }

    private void SelectNavigationItem(AppSection section)
    {
        var allItems = RootNavigation.MenuItems.Concat(RootNavigation.FooterMenuItems).OfType<NavigationViewItem>();
        RootNavigation.SelectedItem = allItems.FirstOrDefault(item => string.Equals(item.Tag as string, section.ToString(), StringComparison.Ordinal));
    }
}
