using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public interface IAuthService
{
    Task<Account?> GetCurrentAccountAsync(CancellationToken cancellationToken);
    Task<Account> SignInAsync(CancellationToken cancellationToken);
    Task SignOutAsync(Guid accountId, CancellationToken cancellationToken);
}
