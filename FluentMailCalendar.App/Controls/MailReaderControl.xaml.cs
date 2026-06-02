using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class MailReaderControl : UserControl
{
    public static readonly DependencyProperty MessageProperty =
        DependencyProperty.Register(nameof(Message), typeof(MailMessage), typeof(MailReaderControl), new PropertyMetadata(null, OnMessageChanged));

    public MailReaderControl()
    {
        InitializeComponent();
    }

    public MailMessage? Message
    {
        get => (MailMessage?)GetValue(MessageProperty);
        set => SetValue(MessageProperty, value);
    }

    public string FromText => Message is null ? string.Empty : $"{Message.SenderName} <{Message.SenderAddress}>";
    public string DateText => Message?.ReceivedAt.LocalDateTime.ToString("f") ?? string.Empty;
    public string SubjectText => Message?.Subject ?? string.Empty;
    public string BodyText => Message?.SafeBody ?? string.Empty;

    private static void OnMessageChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((MailReaderControl)dependencyObject).Bindings.Update();
    }
}
