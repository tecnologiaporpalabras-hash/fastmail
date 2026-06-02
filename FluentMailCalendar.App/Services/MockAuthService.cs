using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public sealed class MockAuthService : IAuthService
{
    public Task<Account?> GetCurrentAccountAsync(CancellationToken cancellationToken) =>
        Task.FromResult<Account?>(MockDataStore.Account);

    public Task<Account> SignInAsync(CancellationToken cancellationToken) =>
        Task.FromResult(MockDataStore.Account);

    public Task SignOutAsync(Guid accountId, CancellationToken cancellationToken) =>
        Task.CompletedTask;
}
