using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public interface IGraphContactService
{
    Task<IReadOnlyList<Contact>> GetContactsAsync(Guid accountId, CancellationToken cancellationToken);
}
