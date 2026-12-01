package SolarStation {
    private import ScalarValues::*;

    // What a requirement may measure of a run. The generator gives these
    // their meaning; here they only need to be declared.
    calc def timeWhen { in condition : Boolean; return : Real; }
    calc def valueAtEnd { in value : Real; return : Real; }
    calc def minimumOf { in value : Real; return : Real; }
    calc def maximumOf { in value : Real; return : Real; }

    part def SolarBattery {
        attribute charge : Real;
        attribute loadPower : Real;
        attribute solarPower : Real default 20.0;
    }

    part def Load {
        attribute requestedPower : Real;
        attribute actualPower : Real;
    }

    state def PowerManager {
        in attribute charge : Real;
        out attribute requestedPower : Real;
        attribute conservePercent : Integer default 20;
        attribute resumePercent : Integer default 28;
        attribute criticalPercent : Integer default 12;
        attribute normalWatts : Integer default 40;
        attribute savingWatts : Integer default 10;
        attribute standbyWatts : Integer default 2;

        entry; then Normal;
        state Normal { entry assign requestedPower := normalWatts; }
        state Conserving {
            entry assign requestedPower := savingWatts; then Saving;
            state Saving;
            state Standby { entry assign requestedPower := standbyWatts; }
            transition shed first Saving accept when charge <= criticalPercent / 100 then Standby;
        }
        transition conserve first Normal accept when charge <= conservePercent / 100 then Conserving;
        transition resume first Conserving accept when charge >= resumePercent / 100 then Normal;
    }

    part def Station {
        attribute batteryMass : Real default 8.0;
        attribute panelMass : Real default 2.5;
        attribute totalMass : Real = batteryMass + panelMass;

        part battery : SolarBattery;
        part load : Load;
        state manager : PowerManager;

        connection sense connect battery.charge to manager.charge;
        connection command connect manager.requestedPower to load.requestedPower;
        connection supply connect load.actualPower to battery.loadPower;
    }

    requirement def ChargeBand {
        doc /* The charge stays inside its band for the whole run. */
        subject station : Station;
        attribute floorPercent : Integer default 15;
        attribute ceilingPercent : Integer default 30;
        require constraint {
            station.battery.charge >= floorPercent / 100 and station.battery.charge <= ceilingPercent / 100
        }
    }

    requirement def Recovery {
        doc /* Having fallen to the conserve level, the station is back above its resume level in time. */
        subject station : Station;
        attribute resumePercent : Integer default 28;
        attribute latestSeconds : Integer default 300;
        require constraint { timeWhen(station.battery.charge >= resumePercent / 100) <= latestSeconds }
    }

    requirement def MassBudget {
        doc /* The station is light enough to lift. */
        subject station : Station;
        require constraint { station.totalMass <= 12.0 }
    }

    analysis def SolarStudy {
        subject station : Station;
        attribute duration : Integer default 600;
        satisfy requirement band : ChargeBand by station;
        satisfy requirement recovery : Recovery by station;
        satisfy requirement mass : MassBudget by station;

        part clear : Station;
        part overcast : Station {
            part :>> battery { attribute :>> solarPower = 5.0; }
        }
        part heavy : Station {
            attribute :>> batteryMass = 11.0;
        }
    }
}
