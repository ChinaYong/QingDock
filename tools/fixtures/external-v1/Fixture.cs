// Test-only external plugin. It references .NET Framework, not QingDock.
using System;
#if FIXTURE_WINDOW
using System.Drawing;
using System.IO;
using System.Threading;
using System.Windows.Forms;
#else
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;
#endif

internal static class Fixture
{
#if FIXTURE_WINDOW
    [STAThread]
    private static int Main(string[] args)
    {
        if (!TryRecordOptInAttempt()) return 2;

        // No UI on incorrect args: a test should not mistake an error for success.
        // No stdin, clipboard, or network. Only the opt-in test files below.
        if (args.Length != 2 ||
            !String.Equals(args[0], "--fixture-mode", StringComparison.Ordinal) ||
            !String.Equals(args[1], "fixed value", StringComparison.Ordinal) ||
            Environment.GetEnvironmentVariable("QINGDOCK_INPUT") != null)
        {
            return 1;
        }
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        using (Form window = new Form())
        {
            window.Text = "QingDock External v1 Fixture Window";
            window.ClientSize = new Size(320, 100);
            window.ShowInTaskbar = true;
            Application.Run(window);
        }
        return 0;
    }

    private static bool TryRecordOptInAttempt()
    {
        try
        {
            string image = Application.ExecutablePath;
            string directory = Path.GetDirectoryName(image);
            string optIn = Path.Combine(directory, "window-attempts.enabled");
            if (!File.Exists(optIn)) return true; // In ordinary use there are no fixture writes.
            if (!String.Equals(Path.GetFileName(image), "fixture-window.exe", StringComparison.Ordinal) ||
                IsReparse(directory) || IsReparse(optIn))
            {
                return false;
            }

            byte[] token = { 113, 105, 110, 103, 100, 111, 99, 107, 45, 99, 105, 45, 118, 49, 10 };
            using (var input = new FileStream(optIn, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                if (input.Length != token.Length) return false;
                foreach (byte value in token)
                    if (input.ReadByte() != value) return false;
            }

            string log = Path.Combine(directory, "window-attempts.log");
            byte[] line = { 97, 116, 116, 101, 109, 112, 116, 10 };
            for (int i = 0; i < 20; ++i)
            {
                try
                {
                    if (File.Exists(log) && IsReparse(log)) return false;
                    // Deny concurrent writers; another launch briefly retries, then appends.
                    using (var output = new FileStream(log, FileMode.Append, FileAccess.Write, FileShare.Read))
                    {
                        if (output.Length > 64 - line.Length) return false;
                        output.Write(line, 0, line.Length);
                        output.Flush(true);
                    }
                    return true;
                }
                catch (IOException) { Thread.Sleep(10); }
            }
            return false;
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    private static bool IsReparse(string path)
    {
        return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
    }
#else
    private static int Main(string[] args)
    {
        if (args.Length != 0) return Reject();
        try
        {
            const int max = 4096;
            var bytes = new byte[max + 1];
            Stream input = Console.OpenStandardInput();
            int count = 0;
            while (count < bytes.Length)
            {
                int read = input.Read(bytes, count, bytes.Length - count);
                if (read == 0) break;
                count += read;
            }
            if (count == 0 || count > max) return Reject();

            var utf8 = new UTF8Encoding(false, true);
            var serializer = new JavaScriptSerializer { MaxJsonLength = max, RecursionLimit = 8 };
            var request = serializer.DeserializeObject(utf8.GetString(bytes, 0, count))
                as Dictionary<string, object>;
            object version, action, surface, text;
            if (request == null ||
                !request.TryGetValue("ApiVersion", out version) || !Object.Equals(version, 1) ||
                !request.TryGetValue("Action", out action) ||
                !request.TryGetValue("Surface", out surface) ||
                !request.TryGetValue("Text", out text))
            {
                return Reject();
            }

            // Do not echo arbitrary inputs or reveal differing failure fields.
            string response;
            if (Object.Equals(action, "read-empty-process") && Object.Equals(surface, "Selection")
                && Object.Equals(text, "") && request.Count == 4 && !request.ContainsKey("Input"))
                response = "external-v1|Selection|confirmed-empty";
            else if (!Object.Equals(action, "read-process"))
                return Reject();
            else if (Object.Equals(surface, "Launcher") && Object.Equals(text, "launcher payload"))
                response = "external-v1|Launcher|launcher payload";
            else if (Object.Equals(surface, "Selection") && Object.Equals(text, "selection payload"))
                response = "external-v1|Selection|selection payload";
            else
                return Reject();

            Console.OutputEncoding = utf8;
            Console.Out.Write(response);
            return 0;
        }
        catch (ArgumentException) { return Reject(); }
        catch (InvalidOperationException) { return Reject(); }
        catch (IOException) { return Reject(); }
    }

    private static int Reject()
    {
        Console.Error.Write("External v1 fixture rejected the request.");
        return 1;
    }
#endif
}
