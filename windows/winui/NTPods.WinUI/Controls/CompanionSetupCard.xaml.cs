using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

public sealed partial class CompanionSetupCard : UserControl
{
    public DaemonClient? Client { get; set; }
    private readonly CompanionSetupControls _setup = new();
    private readonly DispatcherTimer _timeout = new() { Interval = TimeSpan.FromSeconds(10) };
    private ulong _request = (ulong)Random.Shared.NextInt64(1, long.MaxValue);

    public CompanionSetupCard()
    {
        InitializeComponent();
        _timeout.Tick += (_, _) =>
        {
            if (!_setup.Busy) return;
            _setup.SendFailed();
            Client?.RequestCompanionStatus();
            Render();
        };
        Unloaded += (_, _) => _timeout.Stop();
        Loaded += (_, _) => { if (_setup.Busy) _timeout.Start(); };
    }

    public void Update(Snapshot snapshot)
    {
        _setup.Update(snapshot);
        Render();
    }

    public void SetSession(ulong epoch, bool ready)
    {
        _setup.SetSession(epoch, ready);
        Render();
    }

    public void Apply(CompanionStatus status)
    {
        _setup.Apply(status);
        Render();
    }

    public void Complete(DaemonEvent.CommandResult result, ulong epoch)
    {
        if (!_setup.Complete(result, epoch)) return;
        Client?.RequestCompanionStatus();
        Render();
    }

    private void Render()
    {
        if (!_setup.Busy) _timeout.Stop();
        Visibility = _setup.Visible ? Visibility.Visible : Visibility.Collapsed;
        ForgetButton.IsEnabled = _setup.CanForget && Client?.IsReady == true;
        SetupError.Visibility = _setup.Failed ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Forget_Click(object sender, RoutedEventArgs e)
    {
        if (Client is not { IsReady: true } client || client.SessionEpoch != _setup.Epoch ||
            _setup.BeginForget(++_request) is not { } command) return;
        if (client.Send(command)) _timeout.Start();
        else _setup.SendFailed();
        Render();
    }
}
