// rocket-verify <environments.json> <miljönamn> <lösenord|-> <skriptfil.ps1> [privat skyddslösenord]
// Laddar Rockets RD-PSAPI från installationen, ansluter till miljön med Rockets Connect-RDEnvironment
// och kör skriptet. Utdata skrivs rad för rad på stdout. Avslutskod 0 = OK.
// En databasmiljö med privat skydd (Rocket frågar efter det vid första inloggningen) kräver det privata
// skyddslösenordet; utan det returnerar Connect-RDEnvironment utan fel men utan att vara ansluten.
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.Loader;

static class Program
{
    static readonly string RocketDir = Environment.GetEnvironmentVariable("ROCKET_DIR") ?? @"C:\Program Files\Rocket Remote Desktop 2027";

    static int Main(string[] args)
    {
        if (args.Length < 4)
        {
            Console.Error.WriteLine("användning: rocket-verify <environments.json> <miljö> <lösenord|-> <skript.ps1> [privat skyddslösenord]");
            return 2;
        }
        // Rockets beroenden (bl.a. System.Management.Automation 7.6) laddas från installationskatalogen.
        AssemblyLoadContext.Default.Resolving += (ctx, name) =>
        {
            var p = Path.Combine(RocketDir, name.Name + ".dll");
            return File.Exists(p) ? ctx.LoadFromAssemblyPath(p) : null;
        };
        Directory.SetCurrentDirectory(RocketDir);
        return Run(args);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    static int Run(string[] args)
    {
        var iss = System.Management.Automation.Runspaces.InitialSessionState.CreateDefault2();
        iss.ExecutionPolicy = Microsoft.PowerShell.ExecutionPolicy.Bypass;
        using var rs = System.Management.Automation.Runspaces.RunspaceFactory.CreateRunspace(iss);
        rs.Open();
        using var ps = System.Management.Automation.PowerShell.Create();
        ps.Runspace = rs;
        var api = Assembly.LoadFrom(Path.Combine(RocketDir, "RD-PSAPI.dll"));
        ps.AddCommand("Import-Module").AddParameter("Assembly", api).Invoke();
        if (ps.HadErrors) { foreach (var e in ps.Streams.Error) Console.Error.WriteLine("Import: " + e); return 1; }
        ps.Commands.Clear();

        ps.AddCommand("Connect-RDEnvironment").AddParameter("Environment", args[1]).AddParameter("EnvironmentsJson", args[0]);
        if (args[2] != "-") ps.AddParameter("Password", args[2]);
        if (args.Length > 4 && args[4].Length > 0) ps.AddParameter("PrivateProtectionPassword", args[4]);
        ps.AddParameter("PassThrough");
        ps.Invoke();
        if (ps.HadErrors) { foreach (var e in ps.Streams.Error) Console.Error.WriteLine("Connect: " + e); return 1; }
        ps.Commands.Clear();

        // Connect-RDEnvironment kan returnera utan fel utan att ha anslutit (t.ex. saknat privat skyddslösenord).
        ps.AddCommand("Get-RDEnvironmentConnected");
        var connected = ps.Invoke();
        ps.Commands.Clear();
        if (connected.Count == 0 || connected[0]?.BaseObject is not true)
        {
            Console.Error.WriteLine("Connect: miljön är inte ansluten (Get-RDEnvironmentConnected = false); kontrollera lösenord/privat skyddslösenord");
            return 1;
        }

        ps.AddScript(File.ReadAllText(args[3]));
        var output = ps.Invoke();
        foreach (var e in ps.Streams.Error) Console.Error.WriteLine("Skript: " + e);
        foreach (var o in output) Console.WriteLine(o?.ToString());
        return ps.HadErrors ? 1 : 0;
    }
}
