# HyperServices

HyperServices is a Windows service manager built with Rust. It provides a graphical interface for inspecting and managing Windows services as well as services installed by third-party applications.

## Features

- View Windows and third-party services in a searchable, sortable list.
- Filter the list to show all services, Windows services only, or third-party services only.
- Monitor service states with automatic status refresh.
- Start, stop, pause, resume, and restart services when the service supports the requested operation.
- Inspect and edit service properties, including the startup type and logon account.
- Configure service recovery actions.
- Inspect service dependencies and dependent services.
- Review the executable or DLL path and inspect its Authenticode or catalog signature information.
- Export the displayed service information to CSV.
- Export service names and descriptions to JSON to help create translations.
- Use the application in multiple languages. French, English, and German are bundled; additional interface translations can be loaded from a `locales` directory beside the executable.
- Load separate service-name and service-description translations through `locales/services.<language-code>.json`.

## Requirements

- Windows 10 or later.
- Administrator privileges may be required to modify service settings or perform privileged service operations.
- Rust and Cargo are required to build from source.

HyperServices uses Windows Service Control Manager APIs. Some operations may be unavailable depending on the service state, supported control codes, permissions, or Windows restrictions.

## Build from source

Install the stable Rust toolchain, clone the repository, and build the release executable:

```powershell
git clone https://github.com/glito-corex/services-rs.git
cd services-rs
cargo build --release
```

The executable is generated at:

```text
target\release\hyperservices.exe
```

The project is Windows-only and intentionally fails to compile on non-Windows targets.

## Translations

The `locales` directory contains the application interface translations and the service-name/description translation files.

For details about the JSON format, naming conventions, placeholders, and how to add a language, see [locales/README.md](locales/README.md).

Additional translation files can be placed in a `locales` directory next to `hyperservices.exe`. The application loads supported external interface translations at startup. Service text translations use the `services.<language-code>.json` naming format.

## GitHub Actions

The repository includes a GitHub Actions workflow that builds the Windows release executable. Builds are uploaded as workflow artifacts. Pushing a version tag beginning with `v` also creates a GitHub Release containing the executable.

## Important notice

Changing Windows service settings can affect system features, installed applications, and Windows stability. Do not disable or modify a service unless you understand its purpose and the consequences. HyperServices includes confirmation prompts for service deactivation, including additional protection for services identified as critical, but these safeguards cannot guarantee that every unsafe change will be prevented.

## License

HyperServices is proprietary software. All rights are reserved. You may view the source code on GitHub, but copying, modifying, redistributing, sublicensing, or using the software or its source code in another project is not permitted without prior written permission from the copyright holder.

See [LICENSE](LICENSE) for the full terms.
