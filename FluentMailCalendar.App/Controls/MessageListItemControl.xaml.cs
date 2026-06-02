using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI.Text;

namespace FluentMailCalendar.Controls;

public sealed partial class MessageListItemControl : UserControl
{
    public static readonly DependencyProperty MessageProperty =
        DependencyProperty.Register(nameof(Message), typeof(MailMessage), typeof(MessageListItemControl), new PropertyMetadata(null, OnMessageChanged));

    public MessageListItemControl()
    {
        InitializeComponent();
    }

    public MailMessage? Message
    {
        get => (MailMessage?)GetValue(MessageProperty);
        set => SetValue(MessageProperty, value);
    }

    public FontWeight SenderWeight => Message?.IsRead == false ? new FontWeight { Weight = 600 } : new FontWeight { Weight = 400 };
    public FontWeight SubjectWeight => Message?.IsRead == false ? new FontWeight { Weight = 600 } : new FontWeight { Weight = 400 };
    public Visibility UnreadVisibility => Message?.IsRead == false ? Visibility.Visible : Visibility.Collapsed;
    public Visibility AttachmentVisibility => Message?.HasAttachments == true ? Visibility.Visible : Visibility.Collapsed;
    public string ReceivedText => Message?.ReceivedAt.LocalDateTime.ToString("ddd HH:mm") ?? string.Empty;
    public string SenderText => Message?.SenderName ?? string.Empty;
    public string SubjectText => Message?.Subject ?? string.Empty;
    public string PreviewText => Message?.Preview ?? string.Empty;
    public string CategoryText => Message?.Category ?? string.Empty;
    public string AutomationName => Message is null ? "Mensaje" : $"{Message.SenderName}, {Message.Subject}";

    private static void OnMessageChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((MessageListItemControl)dependencyObject).Bindings.Update();
    }
}
