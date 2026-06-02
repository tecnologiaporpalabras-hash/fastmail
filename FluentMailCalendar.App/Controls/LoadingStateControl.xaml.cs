using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class LoadingStateControl : UserControl
{
    public static readonly DependencyProperty MessageProperty =
        DependencyProperty.Register(nameof(Message), typeof(string), typeof(LoadingStateControl), new PropertyMetadata("Cargando...", OnMessageChanged));

    public LoadingStateControl()
    {
        InitializeComponent();
    }

    public string Message
    {
        get => (string)GetValue(MessageProperty);
        set => SetValue(MessageProperty, value);
    }

    private static void OnMessageChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((LoadingStateControl)dependencyObject).Bindings.Update();
    }
}
