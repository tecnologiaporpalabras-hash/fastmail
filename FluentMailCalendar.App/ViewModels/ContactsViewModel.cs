using System.Collections.ObjectModel;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using FluentMailCalendar.Models;
using FluentMailCalendar.Services;

namespace FluentMailCalendar.ViewModels;

public partial class ContactsViewModel(IGraphContactService contactService, IErrorService errorService) : ObservableObject
{
    [ObservableProperty]
    private LoadState loadState = LoadState.Loading;

    public ObservableCollection<Contact> Contacts { get; } = [];

    [RelayCommand]
    private async Task LoadAsync(CancellationToken cancellationToken)
    {
        try
        {
            LoadState = LoadState.Loading;
            Contacts.Clear();
            foreach (var contact in await contactService.GetContactsAsync(MockDataStore.AccountId, cancellationToken))
            {
                Contacts.Add(contact);
            }

            LoadState = Contacts.Count == 0 ? LoadState.Empty : LoadState.Loaded;
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            LoadState = LoadState.Error;
            errorService.Handle(ex, "No se pudieron cargar los contactos.");
        }
    }
}
