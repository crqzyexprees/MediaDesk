# MediaDesk

MediaDesk brings media from many websites into one searchable local library and plays each item on its own page in a filtered tab.

## Language

### Sources

**Source**:
Anything a search can query: a Recipe or a Saved website.
_Avoid_: Site, provider

**Recipe**:
An installed definition that tells MediaDesk how to search one website and extract its media items.
_Avoid_: Site, source definition, scraper

**Saved website**:
A website address the user added themselves and searched without a Recipe. Like a Recipe, it can be switched off, which removes it from every Search scope.
_Avoid_: Site, bookmark, link

### Organizing

**Collection**:
A named group the user creates, holding media items and Saved websites. A Saved website in a Collection can be switched on or off for that Collection only.
_Avoid_: Folder, list, playlist

### Searching

**Search scope**:
The set of Sources one search queries: All sources, All collections, or a single Collection.
_Avoid_: Filter, search mode

**All sources**:
The Search scope covering every switched-on Recipe and Saved website, whether or not it belongs to a Collection. It is the default scope.
_Avoid_: All sites, everywhere

**All collections**:
The Search scope covering the Saved websites switched on in at least one Collection, and the Recipes whose media items appear in any Collection.
_Avoid_: All sites
