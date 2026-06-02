using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class EventCardControl : UserControl
{
    public static readonly DependencyProperty EventProperty =
        DependencyProperty.Register(nameof(Event), typeof(CalendarEvent), typeof(EventCardControl), new PropertyMetadata(null, OnEventChanged));

    public EventCardControl()
    {
        InitializeComponent();
    }

    public CalendarEvent? Event
    {
        get => (CalendarEvent?)GetValue(EventProperty);
        set => SetValue(EventProperty, value);
    }

    public string TimeText => Event is null ? string.Empty : $"{Event.StartsAt:ddd d, HH:mm} - {Event.EndsAt:HH:mm}";
    public string TitleText => Event?.Title ?? string.Empty;
    public string LocationText => Event?.Location ?? string.Empty;

    private static void OnEventChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((EventCardControl)dependencyObject).Bindings.Update();
    }
}
