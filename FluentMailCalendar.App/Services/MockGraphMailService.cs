using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public sealed class MockGraphMailService : IGraphMailService
{
    private Draft? savedDraft;

    public async Task<IReadOnlyList<Account>> GetAccountsAsync(CancellationToken cancellationToken)
    {
        await Task.Delay(120, cancellationToken);
        return [MockDataStore.Account];
    }

    public async Task<IReadOnlyList<MailFolder>> GetFoldersAsync(Guid accountId, CancellationToken cancellationToken)
    {
        await Task.Delay(120, cancellationToken);
        return MockDataStore.Folders.Where(folder => folder.AccountId == accountId).OrderBy(folder => folder.SortOrder).ToList();
    }

    public async Task<IReadOnlyList<MailMessage>> GetMessagesAsync(Guid folderId, int skip, int take, CancellationToken cancellationToken)
    {
        await Task.Delay(180, cancellationToken);

        if (folderId != MockDataStore.InboxId)
        {
            return [];
        }

        return MockDataStore.Messages
            .Skip(skip)
            .Take(take)
            .ToList();
    }

    public async Task<MailMessage?> GetMessageAsync(Guid messageId, CancellationToken cancellationToken)
    {
        await Task.Delay(80, cancellationToken);
        return MockDataStore.Messages.FirstOrDefault(message => message.Id == messageId);
    }

    public async Task SendMessageAsync(Draft draft, CancellationToken cancellationToken)
    {
        await Task.Delay(300, cancellationToken);
        savedDraft = null;
    }

    public async Task<Draft> SaveDraftAsync(Draft draft, CancellationToken cancellationToken)
    {
        await Task.Delay(100, cancellationToken);
        savedDraft = draft;
        savedDraft.UpdatedAt = DateTimeOffset.Now;
        savedDraft.HasUnsavedChanges = false;
        return savedDraft;
    }
}
