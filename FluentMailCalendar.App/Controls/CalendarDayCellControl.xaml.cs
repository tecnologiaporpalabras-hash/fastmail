using FluentMailCalendar.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.UI.Text;

namespace FluentMailCalendar.Controls;

public sealed partial class CalendarDayCellControl : UserControl
{
    public static readonly DependencyProperty DayProperty =
        DependencyProperty.Register(nameof(Day), typeof(CalendarDayItem), typeof(CalendarDayCellControl), new PropertyMetadata(null, OnDayChanged));

    public CalendarDayCellControl()
    {
        InitializeComponent();
    }

    public CalendarDayItem? Day
    {
        get => (CalendarDayItem?)GetValue(DayProperty);
        set => SetValue(DayProperty, value);
    }

    public double CellOpacity => Day?.IsInCurrentMonth == true ? 1 : 0.48;
    public FontWeight DayWeight => Day?.IsToday == true ? new FontWeight { Weight = 600 } : new FontWeight { Weight = 400 };
    public string DayNumber => Day?.DayNumber ?? string.Empty;
    public IReadOnlyList<Models.CalendarEvent> Events => Day?.Events ?? [];
    public Brush DayBrush => Day?.IsToday == true
        ? (Brush)Application.Current.Resources["AccentTextFillColorPrimaryBrush"]
        : (Brush)Application.Current.Resources["TextFillColorPrimaryBrush"];

    private static void OnDayChanged(DependencyObject dependencyObject, DependencyPropertyChangedEventArgs args)
    {
        ((CalendarDayCellControl)dependencyObject).Bindings.Update();
    }
}
