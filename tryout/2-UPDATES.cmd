@echo off
cd /d "%~dp0market"
if not exist host-later (echo Updates are already there. & pause & exit /b)
ren host host-old && ren host-later host && echo Done. Now press "Check now" in the Marketplace.
pause
