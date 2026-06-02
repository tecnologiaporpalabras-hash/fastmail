using System.Net;

namespace FluentMailCalendar.Helpers;

public static class SafeMailBodyHelper
{
    public static string ToPlainTextPreview(string value)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return string.Empty;
        }

        var withoutTags = System.Text.RegularExpressions.Regex.Replace(value, "<.*?>", " ");
        return WebUtility.HtmlDecode(withoutTags).Trim();
    }
}
