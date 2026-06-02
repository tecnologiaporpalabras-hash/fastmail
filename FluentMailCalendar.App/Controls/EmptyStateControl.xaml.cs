using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class EmptyStateControl : UserControl
{
    public static readonly DependencyProperty TitleProperty =
        DependencyProperty.Register(nameof(Title), typeof(string), typeof(EmptyStateControl), new PropertyMetadata("Nada por aquí", OnTextChanged));

    public static readonly DependencyProperty MessageProperty =
        DependencyProperty.Register(nameof(Message), typeof(string), typeof(EmptyStateControl), new PropertyMetadata("Cuando haya contenido, aparecerá aquí.", OnTextChanged));

    public EmptyStateControl()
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
        ((EmptyStateControl)dependencyObject).Bindings.Update();
    }
}
