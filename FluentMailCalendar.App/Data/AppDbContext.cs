using FluentMailCalendar.Models;
using Microsoft.EntityFrameworkCore;

namespace FluentMailCalendar.Data;

public sealed class AppDbContext(DbContextOptions<AppDbContext> options) : DbContext(options)
{
    public DbSet<Account> Accounts => Set<Account>();
    public DbSet<MailFolder> MailFolders => Set<MailFolder>();
    public DbSet<MailMessage> MailMessages => Set<MailMessage>();
    public DbSet<MailAttachment> MailAttachments => Set<MailAttachment>();
    public DbSet<Calendar> Calendars => Set<Calendar>();
    public DbSet<CalendarEvent> CalendarEvents => Set<CalendarEvent>();
    public DbSet<Contact> Contacts => Set<Contact>();
    public DbSet<SyncState> SyncStates => Set<SyncState>();
    public DbSet<Draft> Drafts => Set<Draft>();
    public DbSet<AppSetting> AppSettings => Set<AppSetting>();

    protected override void OnModelCreating(ModelBuilder modelBuilder)
    {
        modelBuilder.Entity<AppSetting>().HasKey(setting => setting.Key);

        modelBuilder.Entity<Account>()
            .HasIndex(account => account.EmailAddress)
            .IsUnique();

        modelBuilder.Entity<MailFolder>()
            .HasOne(folder => folder.Account)
            .WithMany(account => account.MailFolders)
            .HasForeignKey(folder => folder.AccountId)
            .OnDelete(DeleteBehavior.Cascade);

        modelBuilder.Entity<MailMessage>()
            .HasOne(message => message.Folder)
            .WithMany(folder => folder.Messages)
            .HasForeignKey(message => message.FolderId)
            .OnDelete(DeleteBehavior.Cascade);

        modelBuilder.Entity<MailAttachment>()
            .HasOne(attachment => attachment.MailMessage)
            .WithMany(message => message.Attachments)
            .HasForeignKey(attachment => attachment.MailMessageId)
            .OnDelete(DeleteBehavior.Cascade);

        modelBuilder.Entity<Calendar>()
            .HasOne(calendar => calendar.Account)
            .WithMany(account => account.Calendars)
            .HasForeignKey(calendar => calendar.AccountId)
            .OnDelete(DeleteBehavior.Cascade);

        modelBuilder.Entity<CalendarEvent>()
            .HasOne(calendarEvent => calendarEvent.Calendar)
            .WithMany(calendar => calendar.Events)
            .HasForeignKey(calendarEvent => calendarEvent.CalendarId)
            .OnDelete(DeleteBehavior.Cascade);

        modelBuilder.Entity<SyncState>()
            .HasIndex(state => new { state.AccountId, state.Scope })
            .IsUnique();

        modelBuilder.Entity<MailMessage>()
            .HasIndex(message => new { message.FolderId, message.ReceivedAt });

        modelBuilder.Entity<CalendarEvent>()
            .HasIndex(calendarEvent => new { calendarEvent.CalendarId, calendarEvent.StartsAt });
    }
}
