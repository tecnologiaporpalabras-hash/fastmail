using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class ErrorStateControl : UserControl
{
    public static readonly DependencyProperty TitleProperty =
        DependencyProperty.Register(nameof(Title), typeof(string), typeof(ErrorStateControl), new PropertyMetadata("Algo no ha ido bien", OnTextChanged));

    public static readonly DependencyProperty MessageProperty =
        DependencyProperty.Register(nameof(Message), typeof(string), typeof(ErrorStateControl), new PropertyMetadata("Inténtalo de nuevo en unos segundos.", OnTextChanged));

    public ErrorStateControl()
    {
        InitializeComponent();
    }

    public string Title
    {
        get => (string)GetValue(TitleProperty);
        set => SetValue(TitleProperty, value);
    }

    public string Message
    {
        get => (string)GetValue(MessageProperty);
        set => SetValue(MessageProperty, value);
    }

    private static void OnTextChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((ErrorStateControl)dependencyObject).Bindings.Update();
    }
}
