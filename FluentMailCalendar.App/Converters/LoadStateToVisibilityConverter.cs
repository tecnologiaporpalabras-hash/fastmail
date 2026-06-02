using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Data;

namespace FluentMailCalendar.Converters;

public sealed class LoadStateToVisibilityConverter : IValueConverter
{
    public object Convert(object value, Type targetType, object parameter, string language)
    {
        if (value is not LoadState state || parameter is not string expected)
        {
            return Visibility.Collapsed;
        }

        return Enum.TryParse<LoadState>(expected, out var expectedState) && state == expectedState
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        throw new NotSupportedException();
}
