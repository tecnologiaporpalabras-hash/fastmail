using System.Collections.ObjectModel;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class CalendarViewModel(IGraphCalendarService calendarService, IErrorService errorService) : ObservableObject
{
    [ObservableProperty]
    private LoadState loadState = LoadState.Loading;

    [ObservableProperty]
    private DateTimeOffset selectedDate = DateTimeOffset.Now;

    [ObservableProperty]
    private CalendarViewMode viewMode = CalendarViewMode.Month;

    [ObservableProperty]
    private CalendarEvent? selectedEvent;

    [ObservableProperty]
    private string statusText = "Preparando calendario...";

    public ObservableCollection<CalendarDayItem> MonthDays { get; } = [];
    public ObservableCollection<CalendarEvent> AgendaEvents { get; } = [];
    public IReadOnlyList<CalendarViewMode> ViewModes { get; } = [CalendarViewMode.Day, CalendarViewMode.Week, CalendarViewMode.Month];

    public string MonthTitle => SelectedDate.ToString("MMMM yyyy");

    partial void OnSelectedDateChanged(DateTimeOffset value)
    {
        OnPropertyChanged(nameof(MonthTitle));
        LoadCommand.Execute(null);
    }

    [RelayCommand]
    private async Task LoadAsync(CancellationToken cancellationToken)
    {
        try
        {
            LoadState = LoadState.Loading;
            StatusText = "Cargando eventos...";

            var firstDay = new DateTimeOffset(SelectedDate.Year, SelectedDate.Month, 1, 0, 0, 0, SelectedDate.Offset);
            var gridStart = firstDay.AddDays(-(int)firstDay.DayOfWeek);
            var gridEnd = gridStart.AddDays(42);
            var events = await calendarService.GetEventsAsync(gridStart, gridEnd, cancellationToken);

            MonthDays.Clear();
            for (var index = 0; index < 42; index++)
            {
                var date = gridStart.AddDays(index);
                MonthDays.Add(new CalendarDayItem
                {
                    Date = date,
                    IsInCurrentMonth = date.Month == SelectedDate.Month,
                    Events = events.Where(calendarEvent => calendarEvent.StartsAt.Date == date.Date).Take(3).ToList()
                });
            }

            AgendaEvents.Clear();
            foreach (var item in events.Where(calendarEvent => calendarEvent.StartsAt.Date >= DateTimeOffset.Now.Date).Take(6))
            {
                AgendaEvents.Add(item);
            }

            SelectedEvent = AgendaEvents.FirstOrDefault();
            LoadState = MonthDays.Count == 0 ? LoadState.Empty : LoadState.Loaded;
            StatusText = AgendaEvents.Count == 0 ? "Sin próximos eventos." : $"{AgendaEvents.Count} próximos eventos.";
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            LoadState = LoadState.Error;
            StatusText = "No se pudo cargar el calendario.";
            errorService.Handle(ex, StatusText);
        }
    }

    [RelayCommand]
    private void PreviousPeriod() => SelectedDate = SelectedDate.AddMonths(-1);

    [RelayCommand]
    private void NextPeriod() => SelectedDate = SelectedDate.AddMonths(1);

    [RelayCommand]
    private void Today() => SelectedDate = DateTimeOffset.Now;

    [RelayCommand]
    private async Task CreateQuickEventAsync(CancellationToken cancellationToken)
    {
        var calendarEvent = new CalendarEvent
        {
            AccountId = MockDataStore.AccountId,
            CalendarId = MockDataStore.CalendarId,
            Title = "Nuevo evento",
            StartsAt = SelectedDate.Date.AddHours(12),
            EndsAt = SelectedDate.Date.AddHours(12).AddMinutes(30),
            HasReminder = true
        };

        await calendarService.SaveEventAsync(calendarEvent, cancellationToken);
        await LoadAsync(cancellationToken);
    }
}
