using System.Collections.ObjectModel;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class MailViewModel : ObservableObject
{
    private const int PageSize = 50;
    private const int SearchDebounceMilliseconds = 300;
    private readonly IGraphMailService mailService;
    private readonly ISyncService syncService;
    private readonly IErrorService errorService;
    private readonly SemaphoreSlim pageLoadGate = new(1, 1);
    private CancellationTokenSource? folderLoadCts;
    private CancellationTokenSource? searchDebounceCts;
    private int loadedCount;

    [ObservableProperty]
    private LoadState loadState = LoadState.Loading;

    [ObservableProperty]
    private Account? selectedAccount;

    [ObservableProperty]
    private MailFolder? selectedFolder;

    [ObservableProperty]
    private MailMessage? selectedMessage;

    [ObservableProperty]
    private string searchText = string.Empty;

    [ObservableProperty]
    private bool isComposerOpen;

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(LoadMoreCommand))]
    private bool hasMoreMessages;

    [ObservableProperty]
    private bool isLoadingMore;

    [ObservableProperty]
    private string statusText = "Preparando correo...";

    public ObservableCollection<Account> Accounts { get; } = [];
    public ObservableCollection<MailFolder> Folders { get; } = [];
    public ObservableCollection<MailMessage> Messages { get; } = [];
    public ComposeViewModel Composer { get; }
    public string LoadMoreButtonText => IsLoadingMore ? "Cargando..." : HasMoreMessages ? "Cargar mas" : "No hay mas mensajes";

    public MailViewModel(IGraphMailService mailService, ISyncService syncService, IErrorService errorService)
    {
        this.mailService = mailService;
        this.syncService = syncService;
        this.errorService = errorService;
        Composer = new ComposeViewModel(mailService, errorService);
    }

    partial void OnSelectedFolderChanged(MailFolder? value)
    {
        if (value is not null)
        {
            LoadFolderCommand.Execute(value);
        }
    }

    partial void OnSearchTextChanged(string value)
    {
        _ = DebounceSearchAsync();
    }

    partial void OnHasMoreMessagesChanged(bool value)
    {
        OnPropertyChanged(nameof(LoadMoreButtonText));
        LoadMoreCommand.NotifyCanExecuteChanged();
    }

    partial void OnIsLoadingMoreChanged(bool value)
    {
        OnPropertyChanged(nameof(LoadMoreButtonText));
        LoadMoreCommand.NotifyCanExecuteChanged();
    }

    [RelayCommand]
    private async Task LoadAsync(CancellationToken cancellationToken)
    {
        try
        {
            LoadState = LoadState.Loading;
            StatusText = "Cargando cuentas...";

            Accounts.Clear();
            foreach (var account in await mailService.GetAccountsAsync(cancellationToken))
            {
                Accounts.Add(account);
            }

            SelectedAccount = Accounts.FirstOrDefault();
            if (SelectedAccount is null)
            {
                LoadState = LoadState.Empty;
                StatusText = "Añade una cuenta para empezar.";
                return;
            }

            Folders.Clear();
            foreach (var folder in await mailService.GetFoldersAsync(SelectedAccount.Id, cancellationToken))
            {
                Folders.Add(folder);
            }

            SelectedFolder = Folders.FirstOrDefault();
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            LoadState = LoadState.Error;
            StatusText = "No se pudo cargar el correo.";
            errorService.Handle(ex, StatusText);
        }
    }

    [RelayCommand]
    private async Task LoadFolderAsync(MailFolder folder)
    {
        folderLoadCts?.Cancel();
        folderLoadCts = new CancellationTokenSource();
        var cancellationToken = folderLoadCts.Token;

        try
        {
            LoadState = LoadState.Loading;
            StatusText = $"Abriendo {folder.Name}...";
            Messages.Clear();
            SelectedMessage = null;
            loadedCount = 0;
            HasMoreMessages = false;

            await LoadNextPageAsync(cancellationToken);
            LoadState = Messages.Count == 0 ? LoadState.Empty : LoadState.Loaded;
            UpdateMailboxStatus();
            LoadMoreCommand.NotifyCanExecuteChanged();
            SelectedMessage = Messages.FirstOrDefault();
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            LoadState = LoadState.Error;
            StatusText = "No se pudo cargar la carpeta.";
            errorService.Handle(ex, StatusText);
        }
    }

    [RelayCommand(CanExecute = nameof(CanLoadMore))]
    private async Task LoadMoreAsync(CancellationToken cancellationToken)
    {
        try
        {
            await LoadNextPageAsync(cancellationToken);
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            errorService.Handle(ex, "No se pudieron cargar más mensajes.");
        }
    }

    [RelayCommand]
    private async Task SyncAsync(CancellationToken cancellationToken)
    {
        if (SelectedAccount is null)
        {
            return;
        }

        try
        {
            StatusText = "Sincronizando...";
            await syncService.SyncMailAsync(SelectedAccount.Id, cancellationToken);
            StatusText = "Correo actualizado.";
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            errorService.Handle(ex, "No se pudo sincronizar el correo.");
        }
    }

    [RelayCommand]
    private void Compose() => IsComposerOpen = true;

    [RelayCommand]
    private void CloseComposer() => IsComposerOpen = false;

    [RelayCommand]
    private void MarkSelectedAsRead()
    {
        if (SelectedMessage is not null)
        {
            SelectedMessage.IsRead = true;
            OnPropertyChanged(nameof(SelectedMessage));
        }
    }

    private async Task LoadNextPageAsync(CancellationToken cancellationToken)
    {
        if (SelectedFolder is null || IsLoadingMore)
        {
            return;
        }

        await pageLoadGate.WaitAsync(cancellationToken);
        try
        {
            IsLoadingMore = true;
            LoadMoreCommand.NotifyCanExecuteChanged();

            var page = await mailService.GetMessagesAsync(SelectedFolder.Id, loadedCount, PageSize, cancellationToken);
            foreach (var message in page)
            {
                Messages.Add(message);
            }

            loadedCount += page.Count;
            HasMoreMessages = page.Count == PageSize;
            UpdateMailboxStatus();
        }
        finally
        {
            IsLoadingMore = false;
            pageLoadGate.Release();
            LoadMoreCommand.NotifyCanExecuteChanged();
        }
    }

    private bool CanLoadMore() => HasMoreMessages && !IsLoadingMore && LoadState == LoadState.Loaded;

    private async Task DebounceSearchAsync()
    {
        searchDebounceCts?.Cancel();
        searchDebounceCts = new CancellationTokenSource();
        var token = searchDebounceCts.Token;

        try
        {
            await Task.Delay(SearchDebounceMilliseconds, token);
            ApplyLocalSearch();
        }
        catch (OperationCanceledException)
        {
        }
    }

    private void UpdateMailboxStatus()
    {
        if (Messages.Count == 0)
        {
            StatusText = "No hay mensajes en esta carpeta.";
            return;
        }

        var suffix = HasMoreMessages ? "Hay mas disponibles." : "Todos cargados.";
        StatusText = $"{Messages.Count} mensajes cargados. {suffix}";
    }

    private void ApplyLocalSearch()
    {
        if (string.IsNullOrWhiteSpace(SearchText))
        {
            UpdateMailboxStatus();
            return;
        }

        var count = Messages.Count(message =>
            message.Subject.Contains(SearchText, StringComparison.CurrentCultureIgnoreCase) ||
            message.SenderName.Contains(SearchText, StringComparison.CurrentCultureIgnoreCase) ||
            message.Preview.Contains(SearchText, StringComparison.CurrentCultureIgnoreCase));

        StatusText = count == 1 ? "1 resultado encontrado." : $"{count} resultados encontrados.";
    }
}
