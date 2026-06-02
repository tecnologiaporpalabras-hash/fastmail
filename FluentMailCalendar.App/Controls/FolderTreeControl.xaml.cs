using System.Collections;
using FluentMailCalendar.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace FluentMailCalendar.Controls;

public sealed partial class FolderTreeControl : UserControl
{
    public static readonly DependencyProperty FoldersProperty =
        DependencyProperty.Register(nameof(Folders), typeof(IEnumerable), typeof(FolderTreeControl), new PropertyMetadata(null));

    public static readonly DependencyProperty SelectedFolderProperty =
        DependencyProperty.Register(nameof(SelectedFolder), typeof(MailFolder), typeof(FolderTreeControl), new PropertyMetadata(null));

    public FolderTreeControl()
    {
        InitializeComponent();
    }

    public IEnumerable? Folders
    {
        get => (IEnumerable?)GetValue(FoldersProperty);
        set => SetValue(FoldersProperty, value);
    }

    public MailFolder? SelectedFolder
    {
        get => (MailFolder?)GetValue(SelectedFolderProperty);
        set => SetValue(SelectedFolderProperty, value);
    }
}
