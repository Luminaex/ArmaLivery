// Written by ArmaLivery, which puts its own version back whenever this file differs from it.
//
// Looks every second for the next live\manifest_<number>.txt and shows what the newest one says: a vehicle, or a person in
// a uniform or with a backpack, in front of the player. The game keeps the files open that it has read, so ArmaLivery
// never writes one again but adds others under new names.
[] spawn {
    waitUntil {time > 0};
    player allowDamage false;

    private _fnc_vehicle = {
        params ["_class"];
        private _vehicle = objNull;
        // in one go, before the game gives it a random livery
        isNil {
            _vehicle = createVehicle [_class, [0, 0, 0], [], 0, "NONE"];
            _vehicle setVariable ["BIS_enableRandomization", false];
        };
        _vehicle allowDamage false;
        _vehicle setDir (getDir player + 120);
        _vehicle setVehiclePosition [player getRelPos [8 + (sizeOf _class) / 2, 0], [], 0, "CAN_COLLIDE"];
        _vehicle
    };

    private _fnc_person = {
        params ["_class", "_turn"];
        private _group = createGroup [civilian, true];
        private _person = _group createUnit [_class, player getRelPos [3, 0], [], 0, "CAN_COLLIDE"];
        _person allowDamage false;
        _person disableAI "MOVE";
        removeAllWeapons _person;
        removeVest _person;
        removeBackpack _person;
        removeHeadgear _person;
        removeGoggles _person;
        _person setDir (getDir player + _turn);
        _person
    };

    private _seen = 0;
    private _shown = objNull;
    private _shownClass = "";
    while {true} do {
        private _newest = _seen;
        while {fileExists format ["live\manifest_%1.txt", _newest + 1]} do {
            _newest = _newest + 1;
        };
        if (_newest > _seen) then {
            _seen = _newest;
            private _manifest = parseSimpleArray loadFile format ["live\manifest_%1.txt", _seen];
            _manifest params ["_kind", "_class", "_textures"];
            // the same one is kept, so that you can sit in it or walk round it meanwhile
            if (_class != _shownClass || !alive _shown) then {
                if (player in _shown) then {
                    moveOut player;
                    waitUntil {isNull objectParent player};
                };
                deleteVehicle _shown;
                waitUntil {isNull _shown};
                _shown = switch (_kind) do {
                    case "vehicle": {[_class] call _fnc_vehicle};
                    case "person": {[_class, 180] call _fnc_person};
                    case "uniform": {
                        private _wearer = ["B_Survivor_F", 180] call _fnc_person;
                        _wearer forceAddUniform _class;
                        _wearer
                    };
                    case "backpack": {
                        private _wearer = ["B_Survivor_F", 0] call _fnc_person;
                        _wearer addBackpack _class;
                        _wearer
                    };
                };
                _shownClass = _class;
            };
            private _painted = if (_kind == "backpack") then {backpackContainer _shown} else {_shown};
            {
                _painted setObjectTexture _x;
            } forEach _textures;
            systemChat format ["ArmaLivery: %1, number %2", _class, _seen];
        };
        sleep 1;
    };
};
