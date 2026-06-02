using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class SettingsViewModel : ObservableObject
{
    private readonly ISettingsService settingsService;
    private readonly IThemeService themeService;

    [ObservableProperty]
    private AppTheme selectedTheme;

    [ObservableProperty]
    private bool blockRemoteImages;

    [ObservableProperty]
    private bool confirmDestructiveActions;

    public IReadOnlyList<AppTheme> ThemeOptions { get; } = [AppTheme.System, AppTheme.Light, AppTheme.Dark];

    public SettingsViewModel(ISettingsService settingsService, IThemeService themeService)
    {
        this.settingsService = settingsService;
        this.themeService = themeService;
        selectedTheme = settingsService.Theme;
        blockRemoteImages = settingsService.BlockRemoteImages;
        confirmDestructiveActions = settingsService.ConfirmDestructiveActions;
    }

    partial void OnSelectedThemeChanged(AppTheme value) => themeService.ApplyTheme(value);
    partial void OnBlockRemoteImagesChanged(bool value) => settingsService.BlockRemoteImages = value;
    partial void OnConfirmDestructiveActionsChanged(bool value) => settingsService.ConfirmDestructiveActions = value;

    [RelayCommand]
    private void UseSimpleDefaults()
    {
        SelectedTheme = AppTheme.System;
        BlockRemoteImages = true;
        ConfirmDestructiveActions = true;
    }
}
