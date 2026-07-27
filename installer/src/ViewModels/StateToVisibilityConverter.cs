using System;
using System.Globalization;
using System.Windows;
using System.Windows.Data;

namespace PatchTrayInstaller.ViewModels
{
    /// <summary>
    /// Converts an <see cref="InstallerState"/> to <see cref="Visibility"/>
    /// for a specific target state. Each static instance is bound to one
    /// state; the element is Visible only when the bound state matches.
    /// </summary>
    public sealed class StateToVisibilityConverter : IValueConverter
    {
        public InstallerState VisibleState { get; set; }

        public object Convert(object value, Type targetType, object parameter, CultureInfo culture)
        {
            if (value is InstallerState state)
            {
                return state == VisibleState ? Visibility.Visible : Visibility.Collapsed;
            }
            return Visibility.Collapsed;
        }

        public object ConvertBack(object value, Type targetType, object parameter, CultureInfo culture)
        {
            throw new NotSupportedException();
        }

        // Static instances referenced from XAML via x:Static.
        public static readonly StateToVisibilityConverter IdleInstance = new() { VisibleState = InstallerState.Idle };
        public static readonly StateToVisibilityConverter InstallingInstance = new() { VisibleState = InstallerState.Installing };
        public static readonly StateToVisibilityConverter DoneInstance = new() { VisibleState = InstallerState.Done };
        public static readonly StateToVisibilityConverter CancelledInstance = new() { VisibleState = InstallerState.Cancelled };
        public static readonly StateToVisibilityConverter ErrorInstance = new() { VisibleState = InstallerState.Error };
    }
}