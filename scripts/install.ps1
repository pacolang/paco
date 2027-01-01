# Installs Paco on Windows. `paco update` runs it too.
#
#   irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
#   & ([scriptblock]::Create((irm <the same>))) -ModifyPath
#
#   -ModifyPath    add Paco to your user's PATH
#   -PrintLatest   print the tag of the latest release and install nothing
#
# PACO_VERSION        the version to install, such as v0.1.0-rc.1; default: the latest
# PACO_HOME           where to install; default: %USERPROFILE%\.paco
# PACO_DOWNLOAD_URL   where the releases' files are, in one directory per tag
# PACO_RELEASES_URL   the GitHub API that lists the releases
#
# Each version goes to PACO_HOME\<version>. PACO_HOME\current is a junction to the
# one in use, and `bin` and `lib` go through it, so changing it changes both.
param(
    [switch]$ModifyPath,
    [switch]$PrintLatest
)

function Install-Paco {
    param([bool]$ModifyPath, [bool]$PrintLatest)

    Set-StrictMode -Version 2
    $ErrorActionPreference = 'Stop'
    $releasesPage = 'https://github.com/pacolang/paco/releases'

    $curl = Get-Command curl.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $curl) { throw 'curl.exe is not on PATH: it comes with Windows 10 version 1803 and later' }

    function Get-File([string]$Url, [string]$File) {
        & $curl.Source -fsSL --retry 3 -o $File $Url
        return $LASTEXITCODE -eq 0
    }

    function Test-Tag([string]$Tag) {
        return $Tag -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?$'
    }

    # The newest final release, and while there is none, the newest release candidate.
    function Get-LatestTag {
        $url = $env:PACO_RELEASES_URL
        if (-not $url) { $url = 'https://api.github.com/repos/pacolang/paco/releases' }
        $list = [IO.Path]::GetTempFileName()
        try {
            if (-not (Get-File "${url}?per_page=100" $list)) {
                throw "could not list the releases (GitHub limits how often an address may ask): set PACO_VERSION to a version from $releasesPage"
            }
            $found = [regex]::Matches([IO.File]::ReadAllText($list), '"tag_name"\s*:\s*"([^"]*)"')
            $tags = @($found | ForEach-Object { $_.Groups[1].Value })
        } finally {
            Remove-Item -LiteralPath $list -Force
        }
        $final = @($tags | Where-Object { $_ -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' })
        $candidates = @($tags | Where-Object { $_ -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+-rc\.[0-9]+$' })
        $newest = $final + $candidates
        if ($newest.Count -eq 0) { throw "found no release in the list of releases: set PACO_VERSION to a version from $releasesPage" }
        return $newest[0]
    }

    if ($PrintLatest) { return Get-LatestTag }

    if ($env:OS -ne 'Windows_NT') { throw 'this script is for Windows: on Linux and macOS, use install.sh' }
    $arch = $env:PROCESSOR_ARCHITEW6432
    if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64') { throw "there is no Paco release for Windows on $arch, only for x86-64" }
    $target = 'x86_64-pc-windows-msvc'

    # A developer prompt says where the libraries are; otherwise Paco asks Visual Studio, as here.
    if (-not $env:LIB) {
        $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
        $tools = $null
        if (Test-Path -LiteralPath $vswhere) {
            $tools = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        }
        $sdk = Get-ItemProperty -Path 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction SilentlyContinue
        if (-not $tools -or -not $sdk) {
            throw 'Paco needs Visual Studio Build Tools with "Desktop development with C++" and the Windows SDK to link programs: install them from https://visualstudio.microsoft.com/visual-cpp-build-tools/, then run this again'
        }
    }

    $root = $env:PACO_HOME
    if (-not $root) { $root = Join-Path $env:USERPROFILE '.paco' }
    $root = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($root)
    $current = Join-Path $root 'current'

    # A junction is a directory with this attribute. Deleting it, not recursively, leaves its target.
    function Test-Junction([string]$Path) {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        return [bool]($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))
    }

    function Get-Target([string]$Junction) {
        return [string](@((Get-Item -LiteralPath $Junction -Force).Target)[0])
    }

    # Makes `$Link` a junction to `$Target`, or changes where it leads, in one step either way:
    # an install that is interrupted leaves what was there.
    function Set-Junction([string]$Link, [string]$Target) {
        if (-not (Test-Junction $Link)) {
            # Made aside and renamed into place: a junction is a plain directory before it is one.
            $next = Join-Path $tmp 'link'
            New-Item -ItemType Junction -Path $next -Target $Target | Out-Null
            [IO.Directory]::Move($next, $Link)
            return
        }
        if ((Get-Target $Link) -eq $Target) { return }
        # PowerShell and .NET can only delete a junction and make another, which leaves a moment
        # with none; the file system changes the target of one that exists.
        if (-not ('Paco.Junction' -as [type])) {
            Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace Paco
{
    public static class Junction
    {
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern SafeFileHandle CreateFileW(
            string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool DeviceIoControl(
            SafeFileHandle file, uint code, byte[] input, int inputSize,
            IntPtr output, int outputSize, out int returned, IntPtr overlapped);

        public static void Retarget(string junction, string target)
        {
            byte[] substitute = Encoding.Unicode.GetBytes(@"\??\" + target);
            byte[] print = Encoding.Unicode.GetBytes(target);
            // REPARSE_DATA_BUFFER of a mount point: the tag, the length of what follows, the
            // offsets and lengths of the two names, and the names, each ending in a zero.
            MemoryStream buffer = new MemoryStream();
            BinaryWriter data = new BinaryWriter(buffer);
            data.Write(0xA0000003u);
            data.Write((ushort)(8 + substitute.Length + 2 + print.Length + 2));
            data.Write((ushort)0);
            data.Write((ushort)0);
            data.Write((ushort)substitute.Length);
            data.Write((ushort)(substitute.Length + 2));
            data.Write((ushort)print.Length);
            data.Write(substitute);
            data.Write((ushort)0);
            data.Write(print);
            data.Write((ushort)0);
            byte[] bytes = buffer.ToArray();

            // GENERIC_WRITE, every share, OPEN_EXISTING, and the junction itself, not its target.
            using (SafeFileHandle file = CreateFileW(
                junction, 0x40000000u, 7u, IntPtr.Zero, 3u, 0x02200000u, IntPtr.Zero))
            {
                int returned;
                // FSCTL_SET_REPARSE_POINT
                if (file.IsInvalid || !DeviceIoControl(
                    file, 0x000900A4u, bytes, bytes.Length, IntPtr.Zero, 0, out returned, IntPtr.Zero))
                {
                    int error = Marshal.GetLastWin32Error();
                    throw new IOException(
                        "could not change where " + junction + " leads: " + new Win32Exception(error).Message);
                }
            }
        }
    }
}
'@
        }
        [Paco.Junction]::Retarget($Link, $Target)
    }

    # `bin` and `lib` lead through a `current`, and `current` to a version the script installed.
    foreach ($name in 'bin', 'lib', 'current') {
        $path = Join-Path $root $name
        if (-not (Test-Path -LiteralPath $path) -and -not (Test-Junction $path)) { continue }
        $ours = Test-Junction $path
        if ($ours) {
            $leads = Get-Target $path
            if ($name -eq 'current') {
                $ours = -not (Test-Path -LiteralPath $leads) -or (Test-Path -LiteralPath (Join-Path $leads '.paco-install') -PathType Leaf)
            } else {
                $ours = $leads -like "*\current\$name"
            }
        }
        if (-not $ours) { throw "$path exists and is not a link this script made: move it away" }
    }

    $tag = $env:PACO_VERSION
    if ($tag) {
        $tag = 'v' + ($tag -creplace '^v', '')
        if (-not (Test-Tag $tag)) { throw "PACO_VERSION is ``$env:PACO_VERSION``, which is not a version such as v0.1.0" }
    } else {
        $tag = Get-LatestTag
    }
    $version = $tag.Substring(1)
    $dir = Join-Path $root $version
    $marker = Join-Path $dir '.paco-install'
    if ((Test-Path -LiteralPath $dir) -and -not (Test-Path -LiteralPath $marker -PathType Leaf)) {
        throw "$dir exists and was not made by this script: move it away"
    }
    New-Item -ItemType Directory -Force -Path $root | Out-Null

    function Test-Runs([string]$Directory) {
        $exe = Join-Path $Directory 'bin\paco.exe'
        if (-not (Test-Path -LiteralPath $exe)) { return $false }
        try {
            & $exe --version | Out-Null
            return $LASTEXITCODE -eq 0
        } catch {
            return $false
        }
    }

    function Add-ToPath([string]$Bin) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $path = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if (($path -split ';') -notcontains $Bin) {
                $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
                if ($path) { $kind = $key.GetValueKind('Path') }
                $value = (@($Bin, $path) | Where-Object { $_ }) -join ';'
                $key.SetValue('Path', $value, $kind)
                # Setting any user variable tells Windows that the environment changed.
                [Environment]::SetEnvironmentVariable('PACO_PATH_CHANGED', '1', 'User')
                [Environment]::SetEnvironmentVariable('PACO_PATH_CHANGED', $null, 'User')
                Write-Host "added $Bin to your PATH: open a new terminal to use it"
            }
        } finally {
            $key.Dispose()
        }
    }

    # One install into `$root` at a time: two would remove each other's version. Windows
    # closes the file, and so removes it, however the process ends.
    try {
        # Typed arguments: Windows PowerShell has a second constructor that a string also fits.
        $lock = [IO.FileStream]::new(
            (Join-Path $root '.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite,
            [IO.FileShare]::None, 4096, [IO.FileOptions]::DeleteOnClose)
    } catch [IO.IOException] {
        throw "another install into $root is running: $($_.Exception.Message)"
    }
    $tmp = Join-Path $root (".install." + [Guid]::NewGuid().ToString('N'))
    $replaced = Join-Path $tmp 'replaced'
    try {
        New-Item -ItemType Directory -Path $tmp | Out-Null
        if ((Test-Path -LiteralPath $marker -PathType Leaf) -and (Test-Runs $dir)) {
            Write-Host "paco $version is already downloaded"
        } else {
            $archive = "paco-$version-$target.zip"
            $url = $env:PACO_DOWNLOAD_URL
            if (-not $url) { $url = "$releasesPage/download" }
            $url = "$url/$tag"
            Write-Host "downloading paco $version for $target"
            $sums = Join-Path $tmp 'SHA256SUMS'
            if (-not (Get-File "$url/SHA256SUMS" $sums)) { throw "could not download $url/SHA256SUMS: is $tag a release? See $releasesPage" }
            $zip = Join-Path $tmp $archive
            if (-not (Get-File "$url/$archive" $zip)) { throw "could not download $url/$archive; nothing was installed" }
            $expected = ''
            foreach ($line in [IO.File]::ReadAllLines($sums)) {
                $fields = $line -split '\s+'
                if ($fields.Count -ge 2 -and $fields[1].TrimStart('*') -ceq $archive) { $expected = $fields[0]; break }
            }
            if (-not $expected) { throw "SHA256SUMS of $tag has no line for $archive; nothing was installed" }
            $stream = [IO.File]::OpenRead($zip)
            try {
                $hash = [Security.Cryptography.SHA256]::Create().ComputeHash($stream)
            } finally {
                $stream.Dispose()
            }
            $actual = [BitConverter]::ToString($hash).Replace('-', '').ToLowerInvariant()
            if ($actual -ne $expected) { throw "the checksum of $archive is $actual, and SHA256SUMS says $expected; nothing was installed" }
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory($zip, $tmp)
            $new = Join-Path $tmp "paco-$version-$target"
            [IO.File]::WriteAllText((Join-Path $new '.paco-install'), "$tag`n")
            if (-not (Test-Runs $new)) { throw 'the downloaded paco does not run on this system; nothing was installed' }
            # One that is there and does not run is moved aside, and deleted only once the new
            # one is in its place: `current` may lead to it.
            if (Test-Path -LiteralPath $dir) { [IO.Directory]::Move($dir, $replaced) }
            [IO.Directory]::Move($new, $dir)
        }

        if ($ModifyPath) { Add-ToPath (Join-Path $root 'bin') }

        # A link that is there is put right before the switch, as one made when PACO_HOME was
        # spelled otherwise needs: once `current` has moved, nothing may fail. One that is not
        # there yet is made after it, as a junction needs a target that exists.
        $missing = @()
        foreach ($name in 'bin', 'lib') {
            $link = Join-Path $root $name
            if (Test-Junction $link) { Set-Junction $link (Join-Path $current $name) } else { $missing += $name }
        }
        Set-Junction $current $dir
        foreach ($name in $missing) { Set-Junction (Join-Path $root $name) (Join-Path $current $name) }
        Write-Host "paco $version is installed in $dir"

        # The versions this script installed before are no longer in use. Windows keeps the files
        # of a program that runs: what can't be deleted now is deleted by a later run.
        foreach ($old in Get-ChildItem -LiteralPath $root -Directory -Force) {
            # By name: `$root` may be spelled with short names (`RUNNER~1`) and `FullName` with long
            # ones.
            if ($old.Name -eq $version -or (Test-Junction $old.FullName)) { continue }
            # The new version is in use by now: what is left over does not make the install fail.
            try {
                if (-not (Test-Path -LiteralPath (Join-Path $old.FullName '.paco-install') -PathType Leaf)) { continue }
                $aside = $old.FullName
                if ($old.Name -cnotlike '.old-*') {
                    $aside = Join-Path $root ".old-$($old.Name)-$([Guid]::NewGuid().ToString('N'))"
                    try { [IO.Directory]::Move($old.FullName, $aside) } catch { continue }
                    Write-Host "removed paco $($old.Name)"
                }
                # The marker goes last: what is left keeps it, and so a later run knows it.
                Get-ChildItem -LiteralPath $aside -Force | Where-Object { $_.Name -ne '.paco-install' } |
                    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
                if (-not (Get-ChildItem -LiteralPath $aside -Force | Where-Object { $_.Name -ne '.paco-install' })) {
                    Remove-Item -LiteralPath $aside -Recurse -Force -ErrorAction SilentlyContinue
                }
            } catch {
                Write-Warning "could not remove all of $($old.FullName): $($_.Exception.Message)"
            }
        }
    } finally {
        # A version moved aside goes back when nothing took its place.
        if ((Test-Path -LiteralPath $replaced) -and -not (Test-Path -LiteralPath $dir)) {
            [IO.Directory]::Move($replaced, $dir)
        }
        # A junction first: a recursive delete would follow it.
        $link = Join-Path $tmp 'link'
        if (Test-Junction $link) { [IO.Directory]::Delete($link) }
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
        $lock.Dispose()
    }

    $bin = Join-Path $root 'bin'
    if (-not $ModifyPath -and ($env:Path -split ';') -notcontains $bin) {
        Write-Host 'to use paco, add it to your PATH:'
        # In a single-quoted string, as in `C:\Users\O'Brien`, a quote is written twice.
        $quoted = $bin.Replace("'", "''")
        Write-Host "    [Environment]::SetEnvironmentVariable('Path', '$quoted;' + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
    }
}

# The last statement: a script cut short by the download does nothing.
try {
    Install-Paco -ModifyPath $ModifyPath -PrintLatest $PrintLatest
} catch {
    # `irm ... | iex` runs in the user's session, where `exit` would close it.
    if (-not $PSCommandPath) { throw }
    [Console]::Error.WriteLine("error: $($_.Exception.Message)")
    exit 1
}
