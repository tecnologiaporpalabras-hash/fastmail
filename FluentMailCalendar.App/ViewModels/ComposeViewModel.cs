using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class ComposeViewModel(IGraphMailService mailService, IErrorService errorService) : ObservableObject
{
    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(SendCommand))]
    private string to = string.Empty;

    [ObservableProperty]
    private string cc = string.Empty;

    [ObservableProperty]
    private string bcc = string.Empty;

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(SendCommand))]
    private string subject = string.Empty;

    [ObservableProperty]
    [NotifyCanExecuteChangedFor(nameof(SendCommand))]
    private string body = string.Empty;

    [ObservableProperty]
    private string validationMessage = string.Empty;

    [ObservableProperty]
    private bool hasUnsavedChanges;

    [ObservableProperty]
    private DateTimeOffset? lastSavedAt;

    public bool CanSend =>
        LooksLikeRecipients(To) &&
        !string.IsNullOrWhiteSpace(Subject) &&
        !string.IsNullOrWhiteSpace(Body);

    partial void OnToChanged(string value) => MarkDirty();
    partial void OnCcChanged(string value) => MarkDirty();
    partial void OnBccChanged(string value) => MarkDirty();
    partial void OnSubjectChanged(string value) => MarkDirty();
    partial void OnBodyChanged(string value) => MarkDirty();

    [RelayCommand]
    private async Task SaveDraftAsync(CancellationToken cancellationToken)
    {
        if (!HasUnsavedChanges)
        {
            return;
        }

        try
        {
            var draft = ToDraft();
            await mailService.SaveDraftAsync(draft, cancellationToken);
            HasUnsavedChanges = false;
            LastSavedAt = DateTimeOffset.Now;
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            errorService.Handle(ex, "No se pudo guardar el borrador.");
        }
    }

    [RelayCommand(CanExecute = nameof(CanSend))]
    private async Task SendAsync(CancellationToken cancellationToken)
    {
        ValidationMessage = string.Empty;

        if (!LooksLikeRecipients(To))
        {
            ValidationMessage = "Revisa el destinatario antes de enviar.";
            return;
        }

        try
        {
            await mailService.SendMessageAsync(ToDraft(), cancellationToken);
            Reset();
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            errorService.Handle(ex, "No se pudo enviar el correo.");
        }
    }

    [RelayCommand]
    private void Discard() => Reset();

    private Draft ToDraft() => new()
    {
        AccountId = MockDataStore.AccountId,
        To = To,
        Cc = Cc,
        Bcc = Bcc,
        Subject = Subject,
        Body = Body,
        HasUnsavedChanges = HasUnsavedChanges
    };

    private void MarkDirty()
    {
        HasUnsavedChanges = true;
        ValidationMessage = string.Empty;
    }

    private void Reset()
    {
        To = string.Empty;
        Cc = string.Empty;
        Bcc = string.Empty;
        Subject = string.Empty;
        Body = string.Empty;
        ValidationMessage = string.Empty;
        HasUnsavedChanges = false;
        LastSavedAt = null;
    }

    private static bool LooksLikeRecipients(string value) =>
        value.Split(';', ',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .All(recipient => recipient.Contains('@', StringComparison.Ordinal) && recipient.Contains('.', StringComparison.Ordinal));
}
