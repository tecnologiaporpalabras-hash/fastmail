using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

public sealed class MockGraphContactService : IGraphContactService
{
    public async Task<IReadOnlyList<Contact>> GetContactsAsync(Guid accountId, CancellationToken cancellationToken)
    {
        await Task.Delay(120, cancellationToken);

        return
        [
            new() { AccountId = accountId, DisplayName = "Lucia Ramos", EmailAddress = "lucia@contoso.com", Company = "Contoso" },
            new() { AccountId = accountId, DisplayName = "Mateo Gil", EmailAddress = "mateo@example.com", PhoneNumber = "+34 600 000 000" }
        ];
    }
}
