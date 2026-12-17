using System;
using System.Diagnostics;
using System.IO;
using System.Windows.Forms;
using System.Reflection;

[assembly: AssemblyTitle("WiParse")]
[assembly: AssemblyFileVersion("1.2.8.0")]
[assembly: AssemblyVersion("1.2.8.0")]
class Launcher {
    [STAThread]
    static int Main(string[] args) {
        if (args.Length > 1 || (args.Length == 1 && args[0] != "--stop")) return 2;
        try {
            string dir=AppDomain.CurrentDomain.BaseDirectory;
            var ps=new ProcessStartInfo {
                FileName=Path.Combine(Environment.SystemDirectory,@"WindowsPowerShell\v1.0\powershell.exe"),
                Arguments="-NoProfile -NonInteractive -ExecutionPolicy Bypass -File \""+
                    Path.Combine(dir,@"scripts\WiParse-Launch.ps1")+"\""+(args.Length==1?" -StopService":""),
                WorkingDirectory=dir, UseShellExecute=false, CreateNoWindow=true
            };
            using(var p=Process.Start(ps)) { p.WaitForExit(); return p.ExitCode; }
        } catch(Exception ex) {
            MessageBox.Show(ex.Message,"WiParse",MessageBoxButtons.OK,MessageBoxIcon.Warning);
            return 1;
        }
    }
}
