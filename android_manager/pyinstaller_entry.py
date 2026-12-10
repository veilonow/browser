# Entry point for the bundled android-manager executable (PyInstaller cannot run `-m`).
from android_manager.__main__ import main

if __name__ == "__main__":
    main()
