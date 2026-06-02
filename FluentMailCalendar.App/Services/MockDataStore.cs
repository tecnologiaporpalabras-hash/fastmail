using FluentMailCalendar.Models;

namespace FluentMailCalendar.Services;

internal static class MockDataStore
{
    public static readonly Guid AccountId = Guid.Parse("5e4b3e9f-1e6d-4d6a-a9d1-25f6a2104d61");
    public static readonly Guid InboxId = Guid.Parse("ed7983f5-d0ef-44b5-8a13-d381a2689111");
    public static readonly Guid ArchiveId = Guid.Parse("68190a0e-cbca-43e4-a9ef-602fb9d7669e");
    public static readonly Guid CalendarId = Guid.Parse("d5e12ad1-f8a3-4d58-b93e-6d48ff13b647");

    public static Account Account { get; } = new()
    {
        Id = AccountId,
        DisplayName = "Alex Moreno",
        EmailAddress = "alex.moreno@outlook.com",
        AvatarColor = "#0F6CBD",
        LastSyncedAt = DateTimeOffset.Now.AddMinutes(-8)
    };

    public static IReadOnlyList<MailFolder> Folders { get; } =
    [
        new() { Id = InboxId, AccountId = AccountId, ProviderId = "inbox", Name = "Bandeja de entrada", IconGlyph = "\uE715", UnreadCount = 428, SortOrder = 0, IsFavorite = true },
        new() { Id = Guid.Parse("9aa2f61f-4738-4fbd-8d50-5d31e16cb3d9"), AccountId = AccountId, ProviderId = "sent", Name = "Enviados", IconGlyph = "\uE724", SortOrder = 1 },
        new() { Id = Guid.Parse("7d0e0ae2-5b3a-430f-98eb-21c1bd0d446d"), AccountId = AccountId, ProviderId = "drafts", Name = "Borradores", IconGlyph = "\uE70B", SortOrder = 2 },
        new() { Id = ArchiveId, AccountId = AccountId, ProviderId = "archive", Name = "Archivo", IconGlyph = "\uE7B8", SortOrder = 3 },
        new() { Id = Guid.Parse("71df5588-b14d-4a98-95c2-7515d58a4283"), AccountId = AccountId, ProviderId = "deleteditems", Name = "Eliminados", IconGlyph = "\uE74D", SortOrder = 4 }
    ];

    public static IReadOnlyList<MailMessage> Messages { get; } = CreateMessages();

    public static IReadOnlyList<Calendar> Calendars { get; } =
    [
        new() { Id = CalendarId, AccountId = AccountId, ProviderId = "cal-main", Name = "Mi calendario", Color = "#0F6CBD" }
    ];

    public static IReadOnlyList<CalendarEvent> Events { get; } =
    [
        new()
        {
            Id = Guid.Parse("d86c7012-fd19-4f54-b27b-a462f43e2463"),
            AccountId = AccountId,
            CalendarId = CalendarId,
            ProviderId = "e-001",
            Title = "Revision del presupuesto",
            Description = "Repasar version sencilla y proximos pasos.",
            Location = "Teams",
            StartsAt = DateTimeOffset.Now.Date.AddDays(1).AddHours(10),
            EndsAt = DateTimeOffset.Now.Date.AddDays(1).AddHours(10).AddMinutes(30),
            HasReminder = true,
            OnlineMeetingUrl = "https://teams.microsoft.com/"
        },
        new()
        {
            Id = Guid.Parse("07517c56-3ce9-4e01-ae16-6f507e4b20e0"),
            AccountId = AccountId,
            CalendarId = CalendarId,
            ProviderId = "e-002",
            Title = "Compra semanal",
            Location = "Mercado",
            StartsAt = DateTimeOffset.Now.Date.AddDays(2).AddHours(18),
            EndsAt = DateTimeOffset.Now.Date.AddDays(2).AddHours(19),
            HasReminder = true
        },
        new()
        {
            Id = Guid.Parse("c364b445-78ad-44c3-a89a-8e34c5334380"),
            AccountId = AccountId,
            CalendarId = CalendarId,
            ProviderId = "e-003",
            Title = "Cena del viernes",
            Location = "Centro",
            StartsAt = DateTimeOffset.Now.Date.AddDays(5).AddHours(21),
            EndsAt = DateTimeOffset.Now.Date.AddDays(5).AddHours(23),
            RecurrenceKind = EventRecurrenceKind.None
        }
    ];

    private static IReadOnlyList<MailMessage> CreateMessages()
    {
        var messages = new List<MailMessage>
        {
            CreateMessage("m-001", "Microsoft 365", "updates@microsoft.com", "Resumen de seguridad de tu cuenta", "Revisamos los inicios de sesion recientes y no encontramos actividad inusual.", DateTimeOffset.Now.AddMinutes(-24), false, false, "Cuenta"),
            CreateMessage("m-002", "Lucia Ramos", "lucia@contoso.com", "Cafe y revision del presupuesto", "Te mando la version sencilla del presupuesto para verlo manana sin prisa.", DateTimeOffset.Now.AddHours(-2), true, false, "Trabajo"),
            CreateMessage("m-003", "Tienda Norte", "hola@tiendanorte.example", "Tu pedido llega hoy", "La entrega esta prevista entre las 16:00 y las 18:00.", DateTimeOffset.Now.AddHours(-5), false, true, "Compras"),
            CreateMessage("m-004", "Equipo Familia", "familia@example.com", "Cena del viernes", "Reservamos a las 21:00. Confirma si te viene bien.", DateTimeOffset.Now.AddDays(-1).AddHours(3), false, false, "Personal"),
            CreateMessage("m-005", "Banco Azul", "avisos@bancoazul.example", "Nuevo extracto disponible", "Ya puedes consultar el extracto mensual desde la app del banco.", DateTimeOffset.Now.AddDays(-2), false, true, "Finanzas")
        };

        var senders = new[]
        {
            ("Marta Lopez", "marta@example.com", "Personal"),
            ("Contoso", "avisos@contoso.com", "Trabajo"),
            ("Viajes Sol", "reservas@viajessol.example", "Viajes"),
            ("Supermercado", "clientes@super.example", "Compras"),
            ("Microsoft 365", "updates@microsoft.com", "Cuenta"),
            ("Banco Azul", "avisos@bancoazul.example", "Finanzas")
        };

        for (var index = 6; index <= 2500; index++)
        {
            var sender = senders[index % senders.Length];
            messages.Add(CreateMessage(
                $"m-{index:0000}",
                sender.Item1,
                sender.Item2,
                $"Mensaje de ejemplo {index}",
                "Este mensaje existe para probar bandejas grandes sin cargar todo de golpe.",
                DateTimeOffset.Now.AddMinutes(-index * 11),
                index % 9 == 0,
                index % 4 != 0,
                sender.Item3));
        }

        return messages;
    }

    private static MailMessage CreateMessage(
        string providerId,
        string senderName,
        string senderAddress,
        string subject,
        string preview,
        DateTimeOffset receivedAt,
        bool hasAttachments,
        bool isRead,
        string category) =>
        new()
        {
            AccountId = AccountId,
            FolderId = InboxId,
            ProviderId = providerId,
            SenderName = senderName,
            SenderAddress = senderAddress,
            Subject = subject,
            Preview = preview,
            BodyText = $"{preview}\n\nEste cuerpo se carga solo cuando el mensaje esta seleccionado. Los adjuntos quedan diferidos para evitar trabajo innecesario.",
            ReceivedAt = receivedAt,
            HasAttachments = hasAttachments,
            IsRead = isRead,
            Category = category
        };
}
