using System;
using System.Collections.Generic;
using System.IO;

namespace CodexConversationManager;

internal sealed class ProjectStorageSummary
{
	public long TotalBytes { get; set; }

	public int FileCount { get; set; }

	public int DirectoryCount { get; set; }

	public int SkippedCount { get; set; }

	public string Error { get; set; }
}

internal static class ProjectStorageMetrics
{
	public static ProjectStorageSummary Measure(string projectPath)
	{
		ProjectStorageSummary summary = new ProjectStorageSummary();
		if (string.IsNullOrWhiteSpace(projectPath))
		{
			summary.Error = "未记录项目路径";
			return summary;
		}
		string root;
		try
		{
			root = Path.GetFullPath(TextHelpers.StripExtendedPrefix(projectPath));
		}
		catch (Exception ex)
		{
			summary.Error = ex.Message;
			return summary;
		}
		if (!Directory.Exists(root))
		{
			summary.Error = "目录不存在";
			return summary;
		}

		Stack<string> pending = new Stack<string>();
		pending.Push(root);
		while (pending.Count > 0)
		{
			string directory = pending.Pop();
			try
			{
				var folder = new DirectoryInfo(directory);
				if ((folder.Attributes & FileAttributes.ReparsePoint) != 0)
				{
					summary.SkippedCount++;
					continue;
				}
				// DirectoryInfo returns the size and attributes with the enumeration.
				// Avoid reopening each file to query the same metadata twice.
				foreach (var entry in folder.EnumerateFileSystemInfos())
				{
					try
					{
						FileAttributes attributes = entry.Attributes;
						if ((attributes & FileAttributes.ReparsePoint) != 0)
						{
							summary.SkippedCount++;
							continue;
						}
						if ((attributes & FileAttributes.Directory) != 0)
						{
							summary.DirectoryCount++;
							pending.Push(entry.FullName);
						}
						else
						{
							summary.TotalBytes += ((FileInfo)entry).Length;
							summary.FileCount++;
						}
					}
					catch
					{
						summary.SkippedCount++;
					}
				}
			}
			catch
			{
				summary.SkippedCount++;
			}
		}
		return summary;
	}
}
