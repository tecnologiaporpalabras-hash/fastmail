using CommunityToolkit.Mvvm.ComponentModel;
using FluentMailCalendar.Models;

namespace FluentMailCalendar.ViewModels;

public partial class TasksViewModel : ObservableObject
{
    [ObservableProperty]
    private LoadState loadState = LoadState.Empty;

    [ObservableProperty]
    private string title = "Pendientes";

    [ObservableProperty]
    private string message = "Aquí aparecerán tus tareas cuando conectemos Microsoft To Do.";
}
