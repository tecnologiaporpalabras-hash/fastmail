using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class AccountAvatarControl : UserControl
{
    public static readonly DependencyProperty AccountProperty =
        DependencyProperty.Register(nameof(Account), typeof(Account), typeof(AccountAvatarControl), new PropertyMetadata(null, OnAccountChanged));

    public static readonly DependencyProperty SizeProperty =
        DependencyProperty.Register(nameof(Size), typeof(double), typeof(AccountAvatarControl), new PropertyMetadata(36d));

    public AccountAvatarControl()
    {
        InitializeComponent();
    }

    public Account? Account
    {
        get => (Account?)GetValue(AccountProperty);
        set => SetValue(AccountProperty, value);
    }

    public double Size
    {
        get => (double)GetValue(SizeProperty);
        set => SetValue(SizeProperty, value);
    }

    public string Initials => string.Join(string.Empty, (Account?.DisplayName ?? "?")
        .Split(' ', StringSplitOptions.RemoveEmptyEntries)
        .Take(2)
        .Select(part => part[0]))
        .ToUpperInvariant();

    private static void OnAccountChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((AccountAvatarControl)dependencyObject).Bindings.Update();
    }
}
