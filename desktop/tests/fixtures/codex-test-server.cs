// Compile with the .NET Framework compiler in codex-batch.test.cjs only.
using System;
using System.Collections.Generic;
using System.IO;
using System.Web.Script.Serialization;

internal static class FixtureServer
{
    private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();

    private static void Send(object message)
    {
        Console.WriteLine(Json.Serialize(message));
        Console.Out.Flush();
    }

    private static void Main(string[] args)
    {
        string home = Path.GetFullPath(Environment.GetEnvironmentVariable("CODEX_HOME"));
        if (!home.StartsWith(AppDomain.CurrentDomain.BaseDirectory, StringComparison.OrdinalIgnoreCase)
            || string.Join(" ", args) != "app-server --stdio") throw new InvalidOperationException();
        string scenario = Environment.GetEnvironmentVariable("BATCH_TEST_CASE");
        string log = Path.Combine(home, "calls.log");
        File.AppendAllText(log, "start\n");
        int count = 0;
        string line, firstId = null;
        while ((line = Console.ReadLine()) != null)
        {
            var request = Json.Deserialize<Dictionary<string, object>>(line);
            string method = (string)request["method"];
            if (method == "initialized") continue;
            string id = (string)request["id"];
            if (method == "initialize")
            {
                File.AppendAllText(log, "initialize\n");
                if (scenario == "missing-home") { Send(new { id, result = new Dictionary<string, object>() }); continue; }
                Send(new { id, result = new { codexHome = scenario == "wrong-home" ? home + "-other" : home } });
                continue;
            }
            if (method != "thread/delete") throw new InvalidOperationException();
            var parameters = (Dictionary<string, object>)request["params"];
            File.AppendAllText(log, id + " " + parameters["threadId"] + "\n");
            Send(new { method = "thread/updated" });
            if (++count == 1)
            {
                firstId = id;
                if (scenario == "changed-tree")
                {
                    var payload = new {
                        id = Guid.NewGuid().ToString(), parent_thread_id = Environment.GetEnvironmentVariable("FIXTURE_SECOND"),
                        thread_source = "subagent", source = "cli", cwd = home, history_mode = "legacy"
                    };
                    File.WriteAllText(Path.Combine(home, "sessions", "new-child.jsonl"),
                        Json.Serialize(new { type = "session_meta", payload }) + "\n");
                }
                if (scenario == "changed-next" || scenario == "changed-current")
                {
                    string file = Path.Combine(home, "sessions", scenario == "changed-next" ? "second.jsonl" : "first.jsonl");
                    File.AppendAllText(file, " ");
                }
            }
            if (count == 2)
            {
                if (scenario == "exit") return;
                if (scenario == "timeout") System.Threading.Thread.Sleep(60000);
                if (scenario == "stale") id = firstId;
                if (scenario == "error") { Send(new { id, error = new { message = "fixture error" } }); continue; }
                if (scenario == "missing") { Send(new { id }); continue; }
                if (scenario == "invalid") { Send(new { id, result = new { deleted = false } }); continue; }
            }
            // Deliberately leave the file. Only the engine's confirmed cleanup may remove it.
            Send(new { id, result = new Dictionary<string, object>() });
        }
    }
}
