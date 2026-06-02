using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public interface IGraphMailService
{
    Task<IReadOnlyList<Account>> GetAccountsAsync(CancellationToken cancellationToken);
    Task<IReadOnlyList<MailFolder>> GetFoldersAsync(Guid accountId, CancellationToken cancellationToken);
    Task<IReadOnlyList<MailMessage>> GetMessagesAsync(Guid folderId, int skip, int take, CancellationToken cancellationToken);
    Task<MailMessage?> GetMessageAsync(Guid messageId, CancellationToken cancellationToken);
    Task SendMessageAsync(Draft draft, CancellationToken cancellationToken);
    Task<Draft> SaveDraftAsync(Draft draft, CancellationToken cancellationToken);
}
