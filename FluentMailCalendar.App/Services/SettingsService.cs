using FluentMailCalendar.Models;
using Windows.Storage;

namespace FluentMailCalendar.Services;

public sealed class SettingsService : ISettingsService
{
    private const string ThemeKey = "Theme";
    private const string BlockRemoteImagesKey = "BlockRemoteImages";
    private const string ConfirmDestructiveActionsKey = "ConfirmDestructiveActions";
    private readonly ApplicationDataContainer localSettings = ApplicationData.Current.LocalSettings;

    public AppTheme Theme
    {
        get => Enum.TryParse<AppTheme>(localSettings.Values[ThemeKey] as string, out var theme) ? theme : AppTheme.System;
        set => localSettings.Values[ThemeKey] = value.ToString();
    }

    public bool BlockRemoteImages
    {
        get => localSettings.Values[BlockRemoteImagesKey] is not bool value || value;
        set => localSettings.Values[BlockRemoteImagesKey] = value;
    }

    public bool ConfirmDestructiveActions
    {
        get => localSettings.Values[ConfirmDestructiveActionsKey] is not bool value || value;
        set => localSettings.Values[ConfirmDestructiveActionsKey] = value;
    }
}
