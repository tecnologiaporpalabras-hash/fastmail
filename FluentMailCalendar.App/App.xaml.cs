using FluentMailCalendar.Data;
using FluentMailCalendar.Services;
using FluentMailCalendar.ViewModels;
using FluentMailCalendar.Views;
using Microsoft.EntityFrameworkCore;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Microsoft.UI.Xaml;
using Windows.Storage;

namespace FluentMailCalendar;

/// <summary>
/// Provides application-specific behavior to supplement the default Application class.
/// </summary>
public partial class App : Application
{
    public static IServiceProvider Services { get; private set; } = null!;

    /// <summary>
    /// The main application window. Use <c>App.Window</c> from any class that needs
    /// the window reference (for dialogs, pickers, interop, etc.).
    /// </summary>
    public static Window Window { get; private set; } = null!;

    /// <summary>
    /// The UI thread dispatcher. Use <c>App.DispatcherQueue</c> to marshal calls
    /// to the UI thread. Fully qualified to avoid CS0104 ambiguity with
    /// <see cref="Windows.System.DispatcherQueue"/>.
    /// </summary>
    public static Microsoft.UI.Dispatching.DispatcherQueue DispatcherQueue { get; private set; } = null!;

    /// <summary>
    /// The native window handle (HWND). Use for file pickers,
    /// <c>DataTransferManager</c>, and any WinRT interop that requires
    /// <c>InitializeWithWindow</c>.
    /// </summary>
    public static nint WindowHandle =>
        WinRT.Interop.WindowNative.GetWindowHandle(Window);

    /// <summary>
    /// Initializes the singleton application object.
    /// </summary>
    public App()
    {
        InitializeComponent();
        Services = ConfigureServices();
        UnhandledException += OnUnhandledException;
    }

    /// <summary>
    /// Invoked when the application is launched.
    /// </summary>
    /// <param name="args">Details about the launch request and process.</param>
    protected override void OnLaunched(Microsoft.UI.Xaml.LaunchActivatedEventArgs args)
    {
        Window = new MainWindow();
        DispatcherQueue = Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread();
        _ = InitializeDatabaseAsync();
        Window.Activate();
    }

    public static T GetService<T>() where T : notnull =>
        Services.GetRequiredService<T>();

    private static IServiceProvider ConfigureServices()
    {
        var services = new ServiceCollection();
        var databasePath = Path.Combine(ApplicationData.Current.LocalFolder.Path, "fluent-mail-calendar.db");

        services.AddLogging(builder =>
        {
            builder.SetMinimumLevel(LogLevel.Information);
        });

        services.AddDbContext<AppDbContext>(options => options.UseSqlite($"Data Source={databasePath}"));

        services.AddSingleton<IErrorService, ErrorService>();
        services.AddSingleton<ISettingsService, SettingsService>();
        services.AddSingleton<IThemeService, ThemeService>();
        services.AddSingleton<INavigationService, NavigationService>();
        services.AddSingleton<IAuthService, MockAuthService>();
        services.AddSingleton<IGraphMailService, MockGraphMailService>();
        services.AddSingleton<IGraphCalendarService, MockGraphCalendarService>();
        services.AddSingleton<IGraphContactService, MockGraphContactService>();
        services.AddSingleton<ISyncService, MockSyncService>();

        services.AddTransient<ShellViewModel>();
        services.AddTransient<MailViewModel>();
        services.AddTransient<CalendarViewModel>();
        services.AddTransient<SettingsViewModel>();
        services.AddTransient<ContactsViewModel>();
        services.AddTransient<TasksViewModel>();

        services.AddTransient<ShellPage>();
        services.AddTransient<MailPage>();
        services.AddTransient<CalendarPage>();
        services.AddTransient<SettingsPage>();
        services.AddTransient<ContactsPage>();
        services.AddTransient<TasksPage>();

        return services.BuildServiceProvider();
    }

    private async Task InitializeDatabaseAsync()
    {
        try
        {
            using var scope = Services.CreateScope();
            var db = scope.ServiceProvider.GetRequiredService<AppDbContext>();
            await db.Database.EnsureCreatedAsync();
        }
        catch (Exception ex)
        {
            Services.GetRequiredService<IErrorService>().Handle(ex, "No se pudo preparar la caché local.");
        }
    }

    private void OnUnhandledException(object sender, Microsoft.UI.Xaml.UnhandledExceptionEventArgs e)
    {
        Services.GetRequiredService<IErrorService>().Handle(e.Exception, "Error inesperado en la aplicación.");
        e.Handled = true;
    }
}
