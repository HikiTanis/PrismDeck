using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;

namespace CodexConversationManager;

internal sealed class OfficialThreadDeletionResult
{
	public bool Succeeded { get; set; }

	public string CodexPath { get; set; }

	public string Error { get; set; }
}

internal static class CodexAppServerThreadDeletion
{
	private const int TimeoutMilliseconds = 45000;

	internal static Func<string, string, OfficialThreadDeletionResult> TestOverride { get; set; }

	internal static Func<string, string> VersionOutputOverrideForTest { get; set; }

	public static OfficialThreadDeletionResult DeleteThread(string codexHome, string threadId)
	{
		using var batch = OpenBatch(codexHome, new[] { threadId });
		return batch.Delete(codexHome, threadId);
	}

	internal static Batch OpenBatch(string home, IEnumerable<string> approvedRoots)
	{
		CodexDesktopProjectRegistry.EnsureImportCanWrite(home);
		var batch = new Batch(home, approvedRoots);
		try
		{
			batch.Initialize();
			return batch;
		}
		catch
		{
			batch.Dispose();
			throw;
		}
	}

	// A single, synchronous, operation-local client. No outstanding deletes are
	// pipelined and a failed or ambiguous call cannot be retried on a fresh server.
	internal sealed class Batch : IDisposable
	{
		private readonly string home;
		private readonly Queue<string> pending;
		private readonly Func<string, string, OfficialThreadDeletionResult> testDelete;
		private Process server;
		private Task<string> stderr;
		private bool disposed, failed, initialized;

		internal Batch(string codexHome, IEnumerable<string> approvedRoots)
		{
			if (string.IsNullOrWhiteSpace(codexHome)) throw new ArgumentException("Codex 目录为空。", nameof(codexHome));
			home = Path.GetFullPath(codexHome);
			pending = new Queue<string>(approvedRoots);
			var seen = new HashSet<Guid>();
			if (pending.Count == 0 || pending.Any(id => !Guid.TryParse(id, out var parsed) || !seen.Add(parsed)))
				throw new InvalidDataException("删除范围中的会话 ID 无效或重复。");
			testDelete = TestOverride;
		}

		internal bool Owns(string codexHome, Process candidate) =>
			!disposed && !failed && server != null && SameHome(codexHome) &&
			candidate.Id == server.Id && !server.HasExited;

		private bool SameHome(string other) => !string.IsNullOrWhiteSpace(other) &&
			string.Equals(TextHelpers.CanonicalPath(home), TextHelpers.CanonicalPath(other), StringComparison.OrdinalIgnoreCase);

		internal void Initialize()
		{
			if (disposed || initialized) throw new InvalidOperationException("当前删除批次不能重复初始化。");
			initialized = true;
			if (testDelete != null) return;
			string path = ResolveCodexPath(home);
			if (string.IsNullOrWhiteSpace(path))
				throw new FileNotFoundException("没有找到可独立调用的 Codex CLI（codex.exe）。本次没有删除任何会话。");
			var info = new ProcessStartInfo
			{
				FileName = path,
				Arguments = "app-server --stdio",
				WorkingDirectory = AppDomain.CurrentDomain.BaseDirectory,
				UseShellExecute = false,
				RedirectStandardInput = true,
				RedirectStandardOutput = true,
				RedirectStandardError = true,
				CreateNoWindow = true,
				StandardOutputEncoding = Encoding.UTF8,
				StandardErrorEncoding = Encoding.UTF8
			};
			info.EnvironmentVariables["CODEX_HOME"] = home;
			server = Process.Start(info) ?? throw new IOException("无法启动 Codex 后台进程。");
			stderr = ReadErrorTail(server.StandardError);
			var init = Call("initialize", new {
				clientInfo = new { name = "codex-conversation-manager", title = "Codex Conversation Manager",
					version = typeof(CodexAppServerThreadDeletion).Assembly.GetName().Version?.ToString(3) ?? "0.0.0" }
			});
			string reported = Value(init, "codexHome");
			if (!Path.IsPathRooted(reported) || !SameHome(reported))
				throw new InvalidDataException("Codex 未确认本次操作的数据目录，已停止删除。请检查 Codex CLI 版本与数据目录。");
			WriteRequest(server, new Dictionary<string, object> { ["method"] = "initialized" });
		}

		internal void EnsureReady(string codexHome, string threadId)
		{
			if (disposed || failed || !initialized || !SameHome(codexHome) || pending.Count == 0 ||
				!string.Equals(pending.Peek(), threadId, StringComparison.Ordinal))
				throw new InvalidOperationException("删除范围已变化，请重新核查。");
			if (server != null && server.HasExited) throw ServerExited();
		}

		internal OfficialThreadDeletionResult Delete(string codexHome, string threadId)
		{
			try
			{
				EnsureReady(codexHome, threadId);
				CodexDesktopProjectRegistry.EnsureImportCanWrite(codexHome, this);
				if (testDelete != null)
				{
					var result = testDelete(codexHome, threadId);
					if (result?.Succeeded != true) throw new InvalidOperationException(BuildFailureMessage(result?.Error));
					pending.Dequeue();
					return result;
				}
				var reply = Call("thread/delete", new { threadId });
				// The Codex success payload for thread/delete is an empty object.
				if (reply.Count != 0) throw new InvalidDataException("无法确认 Codex 删除结果，已停止后续操作。");
				pending.Dequeue();
				return new OfficialThreadDeletionResult { Succeeded = true, CodexPath = server.StartInfo.FileName, Error = string.Empty };
			}
			catch
			{
				failed = true;
				throw;
			}
		}

		private Dictionary<string, object> Call(string method, object parameters)
		{
			if (server.HasExited) throw ServerExited();
			string id = "ccm-" + Guid.NewGuid().ToString("N");
			WriteRequest(server, new Dictionary<string, object> {
				["method"] = method, ["id"] = id, ["params"] = parameters
			});
			server.StandardInput.Flush();
			var clock = Stopwatch.StartNew();
			while (clock.ElapsedMilliseconds < TimeoutMilliseconds)
			{
				var read = server.StandardOutput.ReadLineAsync();
				if (!read.Wait(Math.Max(1, TimeoutMilliseconds - (int)clock.ElapsedMilliseconds))) break;
				string line = read.GetAwaiter().GetResult();
				if (line == null) throw ServerExited();
				var response = ParseObject(line);
				// Notifications may occur between request and reply. A malformed
				// reply or one for any other request is never proof of deletion.
				if (!response.ContainsKey("id") && response.ContainsKey("method")) continue;
				if (Value(response, "id") != id || response.ContainsKey("method"))
					throw new InvalidDataException("Codex 响应与本次请求不匹配，已停止后续操作。");
				if (response.TryGetValue("error", out object error) && error != null)
					throw new InvalidOperationException(BuildFailureMessage(Value(error as Dictionary<string, object>, "message")));
				if (!(response.TryGetValue("result", out var raw) && raw is Dictionary<string, object> result))
					throw new InvalidDataException("Codex 响应缺少确认结果，已停止后续操作。");
				return result;
			}
			throw new TimeoutException("等待 Codex 确认超时，已停止后续操作。请刷新并核对结果。");
		}

		private Exception ServerExited()
		{
			string detail = ReadCompletedError(stderr, waitForCompletion: true);
			return new IOException("Codex 后台进程在返回确认前退出，已停止后续操作，请刷新核对。" +
				(string.IsNullOrWhiteSpace(detail) ? "" : "\n" + detail));
		}

		private static async Task<string> ReadErrorTail(StreamReader reader)
		{
			var tail = new StringBuilder();
			var buffer = new char[4096];
			int count;
			while ((count = await reader.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false)) > 0)
			{
				tail.Append(buffer, 0, count);
				if (tail.Length > 2000) tail.Remove(0, tail.Length - 2000);
			}
			return tail.ToString();
		}

		public void Dispose()
		{
			if (disposed) return;
			disposed = true;
			if (server == null) return;
			try
			{
				try { server.StandardInput.Close(); } catch (IOException) { }
				if (!server.HasExited && !server.WaitForExit(1500))
				{
					if (!server.HasExited) server.Kill();
					if (!server.WaitForExit(1500)) throw new IOException("Codex 后台进程未能退出，请核对删除结果。");
				}
			}
			finally { server.Dispose(); }
		}
	}

	public static string ResolveCodexPath() => ResolveCodexPath(CodexCatalog.ResolveCodexHome());

	private static string ResolveCodexPath(string codexHome)
	{
		string explicitPath = ResolveExistingCandidate(Environment.GetEnvironmentVariable("CODEX_MIGRATOR_CODEX_PATH"));
		if (!string.IsNullOrWhiteSpace(explicitPath))
		{
			return explicitPath;
		}

		List<string> candidates = new List<string>();
		AddCandidate(candidates, Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "codex.exe"));
		string userProfile = Environment.GetEnvironmentVariable("USERPROFILE");
		if (string.IsNullOrWhiteSpace(userProfile))
		{
			userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
		}
		string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
		string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
		AddCodexDesktopCandidates(candidates, Path.Combine(localAppData, "OpenAI", "Codex"));
		AddCodexDesktopCandidates(candidates, Path.Combine(localAppData, "Programs", "OpenAI", "Codex"));
		AddCandidate(candidates, Path.Combine(appData, "npm", "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-x64", "vendor", "x86_64-pc-windows-msvc", "bin", "codex.exe"));
		AddCandidate(candidates, Path.Combine(appData, "npm", "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-arm64", "vendor", "aarch64-pc-windows-msvc", "bin", "codex.exe"));
		AddCandidate(candidates, Path.Combine(userProfile, ".cache", "codex-runtimes", "codex-primary-runtime", "codex.exe"));
		AddVersionedExtensionCandidates(candidates, Path.Combine(userProfile, ".vscode", "extensions"));
		AddVersionedExtensionCandidates(candidates, Path.Combine(userProfile, ".vscode-insiders", "extensions"));
		AddVersionedExtensionCandidates(candidates, Path.Combine(userProfile, ".cursor", "extensions"));

		string pathValue = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
		foreach (string pathEntry in pathValue.Split(Path.PathSeparator))
		{
			if (!string.IsNullOrWhiteSpace(pathEntry))
			{
				string pathDirectory = pathEntry.Trim().Trim('"');
				AddCandidate(candidates, Path.Combine(pathDirectory, "codex.exe"));
				AddCandidate(candidates, Path.Combine(pathDirectory, "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-x64", "vendor", "x86_64-pc-windows-msvc", "bin", "codex.exe"));
				AddCandidate(candidates, Path.Combine(pathDirectory, "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-arm64", "vendor", "aarch64-pc-windows-msvc", "bin", "codex.exe"));
			}
		}

		return SelectNewestCodexCandidate(candidates, codexHome);
	}

	internal static string SelectNewestCodexCandidateForTest(IEnumerable<string> candidates)
	{
		return SelectNewestCodexCandidate(candidates);
	}

	internal static IReadOnlyList<string> CodexDesktopCandidatesForTest(string installRoot)
	{
		List<string> candidates = new List<string>();
		AddCodexDesktopCandidates(candidates, installRoot);
		return candidates;
	}

	private static string SelectNewestCodexCandidate(IEnumerable<string> candidates, string codexHome = null)
	{
		return (candidates ?? Enumerable.Empty<string>())
			.Distinct(StringComparer.OrdinalIgnoreCase)
			.Select((candidate, order) => new { Path = ResolveExistingCandidate(candidate), Order = order })
			.Where(candidate => !string.IsNullOrWhiteSpace(candidate.Path))
			.Select(candidate => new { candidate.Path, candidate.Order, Version = ReadCodexVersion(candidate.Path, codexHome) })
			.OrderByDescending(candidate => candidate.Version)
			.ThenBy(candidate => candidate.Order)
			.Select(candidate => candidate.Path)
			.FirstOrDefault() ?? string.Empty;
	}

	private static void AddCodexDesktopCandidates(ICollection<string> candidates, string installRoot)
	{
		try
		{
			AddCandidate(candidates, Path.Combine(installRoot, "bin", "codex.exe"));
			AddCandidate(candidates, Path.Combine(installRoot, "app", "bin", "codex.exe"));
			string binRoot = Path.Combine(installRoot, "bin");
			if (Directory.Exists(binRoot))
			{
				foreach (string runtimeDirectory in Directory.EnumerateDirectories(binRoot, "*", SearchOption.TopDirectoryOnly))
				{
					AddCandidate(candidates, Path.Combine(runtimeDirectory, "codex.exe"));
				}
			}
			if (!Directory.Exists(installRoot))
			{
				return;
			}
			foreach (string versionDirectory in Directory.EnumerateDirectories(installRoot, "*", SearchOption.TopDirectoryOnly))
			{
				AddCandidate(candidates, Path.Combine(versionDirectory, "bin", "codex.exe"));
				AddCandidate(candidates, Path.Combine(versionDirectory, "resources", "codex.exe"));
				AddCandidate(candidates, Path.Combine(versionDirectory, "resources", "bin", "codex.exe"));
			}
		}
		catch
		{
		}
	}

	private static void AddVersionedExtensionCandidates(ICollection<string> candidates, string extensionsRoot)
	{
		try
		{
			if (!Directory.Exists(extensionsRoot))
			{
				return;
			}
			foreach (string extension in Directory.EnumerateDirectories(extensionsRoot, "openai.chatgpt-*-win32-*", SearchOption.TopDirectoryOnly))
			{
				AddCandidate(candidates, Path.Combine(extension, "bin", "windows-x86_64", "codex.exe"));
				AddCandidate(candidates, Path.Combine(extension, "bin", "windows-aarch64", "codex.exe"));
			}
		}
		catch
		{
		}
	}

	private static string ResolveExistingCandidate(string candidate)
	{
		try
		{
			if (string.IsNullOrWhiteSpace(candidate))
			{
				return string.Empty;
			}
			string fullPath = Path.GetFullPath(Environment.ExpandEnvironmentVariables(candidate));
			return File.Exists(fullPath) && fullPath.IndexOf("\\WindowsApps\\", StringComparison.OrdinalIgnoreCase) < 0 ? fullPath : string.Empty;
		}
		catch
		{
			return string.Empty;
		}
	}

	private static Version ReadCodexVersion(string path, string codexHome)
	{
		Func<string, string> testOverride = VersionOutputOverrideForTest;
		if (testOverride != null)
		{
			return ParseCodexVersion(testOverride(path));
		}
		Version resolved = new Version(0, 0);
		try
		{
			FileVersionInfo info = FileVersionInfo.GetVersionInfo(path);
			resolved = ParseCodexVersion(string.IsNullOrWhiteSpace(info.ProductVersion) ? info.FileVersion : info.ProductVersion);
		}
		catch
		{
		}
		if (resolved > new Version(0, 0)) return resolved;
		return TestOverride != null ? ProbeCodexVersion(path) : CodexCliVersionCache.GetOrProbe(path, ProbeCodexVersion, codexHome);
	}

	private static Version ProbeCodexVersion(string path)
	{
		try
		{
			ProcessStartInfo info = new ProcessStartInfo
			{
				FileName = path,
				Arguments = "--version",
				WorkingDirectory = AppDomain.CurrentDomain.BaseDirectory,
				UseShellExecute = false,
				RedirectStandardOutput = true,
				RedirectStandardError = true,
				CreateNoWindow = true,
				StandardOutputEncoding = Encoding.UTF8,
				StandardErrorEncoding = Encoding.UTF8
			};
			using Process process = new Process { StartInfo = info };
			process.Start();
			Task<string> standardOutput = process.StandardOutput.ReadToEndAsync();
			Task<string> standardError = process.StandardError.ReadToEndAsync();
			if (!process.WaitForExit(3000))
			{
				try
				{
					process.Kill();
				}
				catch
				{
				}
				return new Version(0, 0);
			}
			return ParseCodexVersion(standardOutput.GetAwaiter().GetResult() + " " + standardError.GetAwaiter().GetResult());
		}
		catch
		{
			return new Version(0, 0);
		}
	}

	private static Version ParseCodexVersion(string raw)
	{
		Match match = Regex.Match(raw ?? string.Empty, @"\d+(?:\.\d+){1,3}");
		return match.Success && Version.TryParse(match.Value, out Version version) ? version : new Version(0, 0);
	}
	private static void AddCandidate(ICollection<string> candidates, string value)
	{
		if (!string.IsNullOrWhiteSpace(value))
		{
			candidates.Add(value);
		}
	}

	private static void WriteRequest(Process process, Dictionary<string, object> request)
	{
		process.StandardInput.WriteLine(JsonSerialization.NewSerializer().Serialize(request));
	}

	private static Dictionary<string, object> ParseObject(string json)
	{
		try
		{
			return JsonSerialization.NewSerializer().DeserializeObject(json) as Dictionary<string, object> ?? new Dictionary<string, object>();
		}
		catch
		{
			return new Dictionary<string, object>();
		}
	}

	private static string Value(Dictionary<string, object> source, string key)
	{
		return source != null && source.TryGetValue(key, out object value) && value != null ? Convert.ToString(value) : string.Empty;
	}

	private static string BuildFailureMessage(string detail)
	{
		return "Codex 官方删除接口拒绝了本次操作；为避免会话内容已删但侧边栏仍残留，本次没有继续执行本地删除。" + (string.IsNullOrWhiteSpace(detail) ? string.Empty : "\n" + detail.Trim());
	}

	private static string ReadCompletedError(Task<string> standardError, bool waitForCompletion)
	{
		if (standardError == null)
		{
			return string.Empty;
		}
		if (!standardError.IsCompleted && waitForCompletion)
		{
			Task.WhenAny(standardError, Task.Delay(1500)).GetAwaiter().GetResult();
		}
		if (!standardError.IsCompleted)
		{
			return string.Empty;
		}
		try
		{
			string value = standardError.GetAwaiter().GetResult() ?? string.Empty;
			value = value.Trim();
			return value.Length <= 2000 ? value : value.Substring(value.Length - 2000);
		}
		catch
		{
			return string.Empty;
		}
	}
}
