#!/usr/bin/env python3
"""Writes the .DS_Store that gives the DMG of call-dmg.sh its window: the app on the left,
Applications on the right. Only needed again when the app's name or the layout changes.

    pip install ds_store
    apps/desktop/scripts/call-dmg-window.py apps/desktop/assets/call-dmg/DS_Store
"""

import sys

from ds_store import DSStore

with DSStore.open(sys.argv[1], "w+") as store:
    store["."]["vSrn"] = ("long", 1)
    store["."]["bwsp"] = {
        "ShowStatusBar": False,
        "ShowToolbar": False,
        "ShowTabView": False,
        "ShowPathbar": False,
        "ShowSidebar": False,
        "ContainerShowSidebar": False,
        "PreviewPaneVisibility": False,
        "SidebarWidth": 0,
        "WindowBounds": "{{240, 240}, {560, 360}}",
    }
    store["."]["icvl"] = ("type", b"icnv")
    store["."]["icvp"] = {
        "viewOptionsVersion": 1,
        "backgroundType": 0,
        "backgroundColorRed": 1.0,
        "backgroundColorGreen": 1.0,
        "backgroundColorBlue": 1.0,
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        "gridSpacing": 100.0,
        "arrangeBy": "none",
        "showIconPreview": False,
        "showItemInfo": False,
        "labelOnBottom": True,
        "textSize": 13.0,
        "iconSize": 112.0,
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
    }
    store["OpenCode Call.app"]["Iloc"] = (150, 160)
    store["Applications"]["Iloc"] = (410, 160)
